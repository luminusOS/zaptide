use super::{Archive, Result, params};
use rusqlite::OptionalExtension;

impl Archive {
    pub fn mark_read(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = 0, marked_unread = 0,
             read_through = MAX(COALESCE(read_through, 0), last_activity) WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn mark_unread(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET marked_unread = 1, pending_read = last_activity WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// An echo of an earlier write must not override a newer offline choice.
    pub fn apply_read_update(&self, id: &str, read: bool, through: Option<i64>) -> Result<()> {
        if read && through.is_none() {
            self.connection.execute(
                "UPDATE chats SET unread = 0,
                 marked_unread = CASE WHEN pending_read IS NULL THEN 0 ELSE marked_unread END,
                 read_through = MAX(COALESCE(read_through, 0), last_activity) WHERE id = ?1",
                [id],
            )?;
            return Ok(());
        }
        if read && let Some(timestamp) = through {
            self.mark_read_through(id, timestamp)?;
        }
        self.connection.execute(
            "UPDATE chats SET marked_unread = ?2 WHERE id = ?1 AND pending_read IS NULL
             AND (?3 IS NULL OR ?3 >= COALESCE(read_through, 0))",
            params![id, !read, through],
        )?;
        Ok(())
    }

    /// A read on another device covers messages up to its position, not newer
    /// arrivals. Keep the position across restarts and history replays.
    pub fn mark_read_through(&self, id: &str, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET read_through = MAX(COALESCE(read_through, 0), ?2),
             unread = MIN(unread, (SELECT COUNT(*) FROM messages
                 WHERE chat = ?1 AND from_me = 0
                 AND timestamp > MAX(COALESCE(read_through, 0), ?2))) WHERE id = ?1",
            params![id, timestamp],
        )?;
        Ok(())
    }

    /// A message id disambiguates rapid messages with the same second-level
    /// timestamp. A receipt for the first must leave the later messages unread.
    pub fn mark_read_to(&self, chat: &str, message: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET
             read_through = MAX(COALESCE(read_through, 0),
                 (SELECT timestamp FROM messages WHERE chat = ?1 AND id = ?2)),
             unread = MIN(unread, (SELECT COUNT(*) FROM messages m
                 JOIN messages boundary ON boundary.chat = m.chat AND boundary.id = ?2
                 WHERE m.chat = ?1 AND m.from_me = 0
                 AND (m.timestamp > boundary.timestamp
                      OR (m.timestamp = boundary.timestamp AND m.rowid > boundary.rowid))))
             WHERE id = ?1 AND EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)",
            params![chat, message],
        )?;
        Ok(())
    }

    pub fn read_through(&self, id: &str) -> Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT read_through FROM chats WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    pub fn queue_read_sync(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pending_read = read_through WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn pending_reads(&self) -> Result<Vec<(String, i64, bool)>> {
        self.connection
            .prepare("SELECT id, pending_read, NOT marked_unread FROM chats WHERE pending_read IS NOT NULL")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect()
    }

    pub fn finish_read_sync(&self, id: &str, through: i64, read: bool) -> Result<()> {
        let id = &*self.resolve_chat(id)?;
        self.connection.execute(
            "UPDATE chats SET pending_read = NULL
             WHERE id = ?1 AND pending_read <= ?2 AND marked_unread != ?3",
            params![id, through, read],
        )?;
        Ok(())
    }

    /// The chat holding an incoming message, when exactly one chat has that id.
    /// Receipts can name a peer by a privacy id that is not mapped yet.
    pub fn incoming_chat_of(&self, id: &str) -> Result<Option<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT chat FROM messages WHERE id = ?1 AND from_me = 0 LIMIT 2")?;
        let chats = statement
            .query_map(params![id], |row| row.get(0))?
            .collect::<Result<Vec<String>>>()?;
        Ok(match chats.as_slice() {
            [chat] => Some(chat.clone()),
            _ => None,
        })
    }

    pub fn history_unread(&self, id: &str, unread: u32) -> Result<u32> {
        let Some(through) = self.read_through(id)? else {
            return Ok(unread);
        };
        let remaining: u32 = self.connection.query_row(
            "SELECT COUNT(*) FROM messages WHERE chat = ?1 AND from_me = 0 AND timestamp > ?2",
            params![id, through],
            |row| row.get(0),
        )?;
        Ok(unread.min(remaining))
    }

    pub fn set_unread(&self, id: &str, unread: u32) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = ?2 WHERE id = ?1",
            params![id, unread],
        )?;
        Ok(())
    }

    pub fn bump_unread(&self, id: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET unread = unread + 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn unread_incoming(&self, chat: &str, limit: u32) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT id, sender FROM messages WHERE chat = ?1 AND from_me = 0
             AND timestamp >= COALESCE((SELECT read_through FROM chats WHERE id = ?1), -1)
             ORDER BY timestamp DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![chat, i64::from(limit)], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        rows.collect()
    }
}
