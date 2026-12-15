//! Status updates kept across restarts.
//!
//! Statuses expire 24 hours after posting and never enter the chat
//! transcript. They still belong in the encrypted archive so a restart
//! keeps showing the ones WhatsApp will not deliver again; a dedicated
//! table keeps them apart from chats and messages.

use super::{Archive, Result};
use crate::model::{Content, Reaction};
use rusqlite::params;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS statuses (
    sender TEXT NOT NULL,
    id TEXT NOT NULL,
    from_me INTEGER NOT NULL,
    timestamp INTEGER NOT NULL,
    content TEXT NOT NULL,
    thumbnail BLOB,
    raw BLOB NOT NULL,
    background INTEGER,
    viewed INTEGER NOT NULL DEFAULT 0,
    reactions TEXT NOT NULL DEFAULT '[]',
    viewers TEXT NOT NULL DEFAULT '[]',
    recipients TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (sender, id)
);
CREATE INDEX IF NOT EXISTS statuses_by_time ON statuses (timestamp);
";

/// One status update as stored, with everything the worker needs to show,
/// reply, react, or revoke it after a restart.
#[derive(Clone, Debug)]
pub struct StoredStatus {
    pub sender: String,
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
    pub recipients: Vec<String>,
}

fn conversion_error(error: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

impl Archive {
    /// Inserts or replaces one update.
    pub fn save_status(&self, status: &StoredStatus) -> Result<()> {
        let content = serde_json::to_string(&status.content).map_err(conversion_error)?;
        let reactions = serde_json::to_string(&status.reactions).map_err(conversion_error)?;
        let viewers = serde_json::to_string(&status.viewers).map_err(conversion_error)?;
        let recipients = serde_json::to_string(&status.recipients).map_err(conversion_error)?;
        self.connection.execute(
            "INSERT INTO statuses (
                 sender, id, from_me, timestamp, content, thumbnail, raw,
                 background, viewed, reactions, viewers, recipients
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (sender, id) DO UPDATE SET
                 from_me = excluded.from_me,
                 timestamp = excluded.timestamp,
                 content = excluded.content,
                 thumbnail = excluded.thumbnail,
                 raw = excluded.raw,
                 background = excluded.background,
                 viewed = excluded.viewed,
                 reactions = excluded.reactions,
                 viewers = excluded.viewers,
                 recipients = excluded.recipients",
            params![
                status.sender,
                status.id,
                status.from_me,
                status.timestamp,
                content,
                status.thumbnail,
                status.raw,
                status.background,
                status.viewed,
                reactions,
                viewers,
                recipients,
            ],
        )?;
        Ok(())
    }

    /// Records that an update was seen, without rewriting its content.
    pub fn set_status_viewed(&self, sender: &str, id: &str, viewed: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE statuses SET viewed = ?3 WHERE sender = ?1 AND id = ?2",
            params![sender, id, viewed],
        )?;
        Ok(())
    }

    /// Removes one update.
    pub fn delete_status(&self, sender: &str, id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM statuses WHERE sender = ?1 AND id = ?2",
            params![sender, id],
        )?;
        Ok(())
    }

    /// Drops updates older than the 24 hour lifetime.
    pub fn prune_statuses(&self, cutoff: i64) -> Result<()> {
        self.connection
            .execute("DELETE FROM statuses WHERE timestamp < ?1", params![cutoff])?;
        Ok(())
    }

    /// Forgets every stored update, as a logout does.
    pub fn clear_statuses(&self) -> Result<()> {
        self.connection.execute("DELETE FROM statuses", [])?;
        Ok(())
    }

    /// Every stored update, oldest first. Rows whose content no longer
    /// deserializes are skipped rather than failing the whole restore.
    pub fn statuses(&self) -> Result<Vec<StoredStatus>> {
        let mut statement = self.connection.prepare(
            "SELECT sender, id, from_me, timestamp, content, thumbnail, raw,
                    background, viewed, reactions, viewers, recipients
             FROM statuses
             ORDER BY timestamp ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<Vec<u8>>>(5)?,
                row.get::<_, Vec<u8>>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
            ))
        })?;
        let mut statuses = Vec::new();
        for row in rows {
            let (
                sender,
                id,
                from_me,
                timestamp,
                content,
                thumbnail,
                raw,
                background,
                viewed,
                reactions,
                viewers,
                recipients,
            ) = row?;
            let Ok(content) = serde_json::from_str::<Content>(&content) else {
                continue;
            };
            statuses.push(StoredStatus {
                sender,
                id,
                from_me: from_me != 0,
                timestamp,
                content,
                thumbnail,
                raw,
                background: background.and_then(|value| u32::try_from(value).ok()),
                viewed: viewed != 0,
                reactions: serde_json::from_str(&reactions).unwrap_or_default(),
                viewers: serde_json::from_str(&viewers).unwrap_or_default(),
                recipients: serde_json::from_str(&recipients).unwrap_or_default(),
            });
        }
        Ok(statuses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Media;

    const SENDER: &str = "15550002222@s.whatsapp.net";

    fn stored(id: &str, timestamp: i64, viewed: bool) -> StoredStatus {
        StoredStatus {
            sender: SENDER.to_owned(),
            id: id.to_owned(),
            from_me: false,
            timestamp,
            content: Content::Image {
                caption: Some("synthetic".to_owned()),
                media: Media {
                    mime: "image/jpeg".to_owned(),
                    size: 9,
                    width: Some(2),
                    height: Some(2),
                    path: Some(std::path::PathBuf::from("/tmp/synthetic.jpg")),
                    state: Default::default(),
                    view_once: false,
                },
            },
            thumbnail: Some(vec![1, 2, 3]),
            raw: vec![4, 5],
            background: None,
            viewed,
            reactions: vec![Reaction {
                sender: SENDER.to_owned(),
                from_me: false,
                emoji: "❤️".to_owned(),
                count: None,
            }],
            viewers: Vec::new(),
            recipients: Vec::new(),
        }
    }

    #[test]
    fn a_status_round_trips_and_replaces_its_older_copy() {
        let archive = Archive::in_memory().unwrap();
        archive.save_status(&stored("one", 100, false)).unwrap();
        archive.save_status(&stored("one", 100, true)).unwrap();
        archive.save_status(&stored("two", 50, false)).unwrap();

        let all = archive.statuses().unwrap();
        assert_eq!(
            all.iter()
                .map(|status| status.id.as_str())
                .collect::<Vec<_>>(),
            ["two", "one"]
        );
        let one = &all[1];
        assert!(one.viewed);
        assert_eq!(one.thumbnail.as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(one.raw, [4, 5]);
        assert_eq!(one.reactions.len(), 1);
        assert_eq!(
            one.content.media().unwrap().path.as_deref(),
            Some(std::path::Path::new("/tmp/synthetic.jpg"))
        );
    }

    #[test]
    fn viewing_pruning_and_removal_update_the_stored_row() {
        let archive = Archive::in_memory().unwrap();
        archive.save_status(&stored("one", 100, false)).unwrap();
        archive.save_status(&stored("old", 1, false)).unwrap();

        archive.set_status_viewed(SENDER, "one", true).unwrap();
        assert!(archive.statuses().unwrap()[1].viewed);

        archive.prune_statuses(50).unwrap();
        let left = archive.statuses().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "one");

        archive.delete_status(SENDER, "one").unwrap();
        assert!(archive.statuses().unwrap().is_empty());

        archive.save_status(&stored("three", 100, false)).unwrap();
        archive.clear_statuses().unwrap();
        assert!(archive.statuses().unwrap().is_empty());
    }
}
