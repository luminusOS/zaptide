use super::*;
use crate::model::Contact;

fn contact_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Contact> {
    Ok(Contact {
        id: row.get(0)?,
        full_name: row.get(1)?,
        push_name: row.get(2)?,
    })
}

impl Archive {
    /// Stores a verified identity mapping and joins its archived conversation.
    /// Returns whether the canonical chat or its preferences changed.
    pub fn put_lid(&self, lid: &str, pn: &str) -> Result<bool> {
        self.atomic(|| self.store_lid(lid, pn))
    }

    pub(crate) fn put_lid_with_archived(
        &self,
        lid: &str,
        pn: &str,
        archived: bool,
        uncertain: bool,
    ) -> Result<bool> {
        self.atomic(|| {
            let changed = self.store_lid(lid, pn)?;
            if !self.set_archived_checked(&format!("{pn}@s.whatsapp.net"), archived)? {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            if uncertain {
                self.connection.execute(
                    "UPDATE chats SET archive_uncertain = 1, archive_uncertainty_token = hex(randomblob(16)) WHERE id = ?1",
                    [format!("{pn}@s.whatsapp.net")],
                )?;
            }
            Ok(changed)
        })
    }

    /// Whether any table the merge below moves rows between holds data under
    /// the privacy-ID alias. A mapping replayed at startup normally has none:
    /// its histories were joined when the mapping was first learned.
    fn lid_has_alias_rows(&self, alias: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM chats WHERE id = ?1)
             OR EXISTS(SELECT 1 FROM contacts WHERE id = ?1)
             OR EXISTS(SELECT 1 FROM messages WHERE chat = ?1)
             OR EXISTS(SELECT 1 FROM stars WHERE chat = ?1)
             OR EXISTS(SELECT 1 FROM pins WHERE chat = ?1)
             OR EXISTS(SELECT 1 FROM polls WHERE chat = ?1)
             OR EXISTS(SELECT 1 FROM poll_history WHERE chat = ?1)
             OR EXISTS(SELECT 1 FROM poll_votes WHERE chat = ?1)
             OR EXISTS(SELECT 1 FROM group_receipts WHERE chat = ?1 OR recipient = ?1)
             OR EXISTS(SELECT 1 FROM message_keeps WHERE chat = ?1)",
            [alias],
            |row| row.get::<_, i64>(0).map(|value| value != 0),
        )
    }

    fn store_lid(&self, lid: &str, pn: &str) -> Result<bool> {
        let alias = format!("{lid}@lid");
        let canonical = format!("{pn}@s.whatsapp.net");
        let stored = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM lids WHERE lid = ?1 AND pn = ?2)",
            params![lid, pn],
            |row| row.get::<_, i64>(0).map(|value| value != 0),
        )?;
        // Replaying an already joined mapping must not pay the full merge
        // cost per mapping on every startup; only an alias holding rows can
        // still need joining or split repair.
        let has_alias_rows = self.lid_has_alias_rows(&alias)?;
        if !stored {
            self.connection.execute(
                "INSERT INTO lids (lid, pn) VALUES (?1, ?2) ON CONFLICT(lid) DO UPDATE SET pn = excluded.pn",
                params![lid, pn],
            )?;
        }
        if !has_alias_rows {
            return Ok(false);
        }
        let alias_uncertain: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM chats WHERE id = ?1 AND archive_uncertain != 0)",
            [&alias],
            |row| row.get(0),
        )?;
        let latest = [
            self.archive_intent(&alias)?,
            self.archive_intent(&canonical)?,
        ]
        .into_iter()
        .flatten()
        .max_by_key(|intent| intent.sequence);
        self.merge_group_recipient(&alias, &canonical)?;
        let changed = self.connection.execute(
            "INSERT INTO chats (id, name, kind, pinned, pinned_at, pin_updated_at,
                muted_until, mute_updated_at, locked, lock_updated_at)
             SELECT ?2, ?3, 'direct', pinned, pinned_at, pin_updated_at,
                muted_until, mute_updated_at, locked, lock_updated_at FROM chats WHERE id = ?1
                AND (pin_updated_at IS NOT NULL OR mute_updated_at IS NOT NULL
                    OR lock_updated_at IS NOT NULL OR locked)
             ON CONFLICT(id) DO UPDATE SET
                pinned = CASE WHEN excluded.pin_updated_at >= COALESCE(pin_updated_at, -1)
                    THEN excluded.pinned ELSE pinned END,
                pinned_at = CASE WHEN excluded.pin_updated_at >= COALESCE(pin_updated_at, -1)
                    THEN excluded.pinned_at ELSE pinned_at END,
                pin_updated_at = NULLIF(MAX(COALESCE(pin_updated_at, -1), COALESCE(excluded.pin_updated_at, -1)), -1),
                muted_until = CASE WHEN excluded.mute_updated_at >= COALESCE(mute_updated_at, -1)
                    THEN excluded.muted_until ELSE muted_until END,
                mute_updated_at = NULLIF(MAX(COALESCE(mute_updated_at, -1), COALESCE(excluded.mute_updated_at, -1)), -1),
                locked = CASE WHEN excluded.lock_updated_at >= COALESCE(lock_updated_at, -1)
                    THEN excluded.locked
                    WHEN lock_updated_at IS NULL AND excluded.lock_updated_at IS NULL
                    THEN MAX(locked, excluded.locked) ELSE locked END,
                lock_updated_at = NULLIF(MAX(COALESCE(lock_updated_at, -1), COALESCE(excluded.lock_updated_at, -1)), -1)",
            params![alias, canonical, pn],
        )?;
        let merged = self.merge_lid_chat(&alias, &canonical)?;
        if let Some(intent) = latest {
            self.connection.execute(
                "UPDATE chats SET archived = ?2, archive_sequence = ?3, archive_local = ?4 WHERE id = ?1",
                params![canonical, intent.archived, intent.sequence, intent.local],
            )?;
        }
        if alias_uncertain {
            self.connection.execute(
                "UPDATE chats SET archive_uncertain = 1, archive_uncertainty_token = hex(randomblob(16)) WHERE id = ?1",
                [&canonical],
            )?;
        }
        Ok(changed > 0 || merged)
    }

    pub fn lids(&self) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare("SELECT lid, pn FROM lids")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    pub fn upsert_contact(&self, contact: &Contact) -> Result<()> {
        self.connection
            .prepare_cached(
                "INSERT INTO contacts (id, full_name, push_name) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET
                    full_name = COALESCE(excluded.full_name, full_name),
                    push_name = COALESCE(excluded.push_name, push_name)",
            )?
            .execute(params![contact.id, contact.full_name, contact.push_name])?;
        Ok(())
    }

    /// Drops the name a contact was saved under; `upsert_contact` keeps it.
    pub fn forget_contact_name(&self, id: &str) -> Result<()> {
        self.connection
            .execute("UPDATE contacts SET full_name = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Records whether the account's address book holds `id`. A contact name
    /// alone does not say so: history also names chats with strangers.
    pub fn set_in_address_book(&self, id: &str, saved: bool) -> Result<()> {
        let statement = if saved {
            "INSERT OR IGNORE INTO address_book (id) VALUES (?1)"
        } else {
            "DELETE FROM address_book WHERE id = ?1"
        };
        self.connection.prepare_cached(statement)?.execute([id])?;
        Ok(())
    }

    pub fn address_book(&self) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare("SELECT id FROM address_book")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        rows.collect()
    }

    pub fn contact(&self, id: &str) -> Result<Option<Contact>> {
        self.connection
            .query_row(
                "SELECT id, full_name, push_name FROM contacts WHERE id = ?1",
                params![id],
                contact_from_row,
            )
            .optional()
    }

    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let mut statement = self
            .connection
            .prepare("SELECT id, full_name, push_name FROM contacts")?;
        let rows = statement.query_map([], contact_from_row)?;
        rows.collect()
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub(crate) fn mark_logout_cleanup_required(&self) -> Result<()> {
        self.connection
            .execute_batch("PRAGMA synchronous = FULL;")?;
        let marker = self.set_meta("logout_cleanup_required", "1");
        let restore = self
            .connection
            .execute_batch("PRAGMA synchronous = NORMAL;");
        marker?;
        restore?;
        Ok(())
    }

    pub(crate) fn logout_cleanup_required(&self) -> Result<bool> {
        Ok(self.meta("logout_cleanup_required")?.as_deref() == Some("1"))
    }

    pub(crate) fn finish_logout_cleanup(&self) -> Result<()> {
        self.connection
            .execute("DELETE FROM meta WHERE key = 'logout_cleanup_required'", [])?;
        Ok(())
    }
}
