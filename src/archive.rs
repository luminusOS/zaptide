//! SQLite archive of chats, messages, contacts, and stickers.
//!
//! Each message keeps its raw protobuf because attachment download keys may be
//! needed long after history sync.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{Chat, ChatKind, Content, Delivery, Message};

mod calls;
mod channels;
mod contacts;
mod deletion;
mod derived;
mod encryption;
mod identity;
mod lists;
mod secrets;
pub(crate) use encryption::{
    Database as EncryptedDatabase, device_store_key, key_literal as sqlcipher_key_literal,
    keyed as open_keyed, open as open_encrypted,
};
pub use encryption::{
    archive_key_identity, copy_archive_key, forget_archive_key, forget_handed_over_key,
};
mod expiry;
mod media;
mod pins;
mod polls;
mod read_state;
mod receipts;
mod remote_deletions;
mod row;
mod shared_links;
mod stars;
mod statuses;
#[allow(unused_imports)]
pub use expiry::ExpiredMessage;
pub use lists::{ListRecovery, RecoveryOutcome};
pub use pins::PinnedMessage;
pub use polls::PollVote;
pub use remote_deletions::{RemoteDeletion, RemoteDeletionKind};
pub use stars::StarredMessage;
pub use statuses::StoredStatus;

#[derive(Clone, Debug)]
pub struct PhoneSticker {
    pub hash: String,
    pub raw: Vec<u8>,
    #[cfg(test)]
    pub last_used: i64,
    pub path: Option<std::path::PathBuf>,
    #[cfg(test)]
    pub favorite: bool,
    #[cfg(test)]
    pub recent: bool,
}

#[derive(Clone, Debug)]
pub struct ArchivedSticker {
    pub last_used: i64,
    pub path: std::path::PathBuf,
}

pub struct Archive {
    connection: Connection,
}

pub type Result<T> = std::result::Result<T, rusqlite::Error>;
#[derive(Clone, Copy)]
pub(crate) struct ArchiveIntent {
    pub sequence: i64,
    pub archived: bool,
    pub local: bool,
}
type PendingQuotedMessage = (String, String, String, Vec<u8>);
type FailedQuotedMessage = (String, Vec<u8>);
type MediaPathRow = (
    i64,
    String,
    String,
    Option<std::path::PathBuf>,
    Option<std::path::PathBuf>,
);

struct StoredMessageProjection {
    status: i64,
    content: String,
    edited: bool,
    same_raw: bool,
    mentions: String,
    reactions: String,
}

pub(crate) fn expiration_deadline(timestamp: i64, expiration: Option<u32>) -> Option<i64> {
    expiration
        .filter(|seconds| *seconds != 0)
        .map(|seconds| timestamp.saturating_add(i64::from(seconds)))
}

const BATCH: &str = "archive_batch";

/// Statements prepared once and reused: the hot reads and the history,
/// receipt and re-derive writes. Keep it at least the number of
/// `prepare_cached` call sites so none of them is evicted.
const CACHED_STATEMENTS: usize = 24;

fn preserve_media_path(existing: &Content, incoming: &mut Content) {
    let (existing_media, incoming_media) = match (existing, &mut *incoming) {
        (Content::Image { media: old, .. }, Content::Image { media: new, .. })
        | (Content::Video { media: old, .. }, Content::Video { media: new, .. })
        | (Content::Audio { media: old, .. }, Content::Audio { media: new, .. })
        | (Content::Document { media: old, .. }, Content::Document { media: new, .. })
        | (Content::Sticker { media: old, .. }, Content::Sticker { media: new, .. }) => (old, new),
        _ => return,
    };
    if existing_media.path.is_some() {
        incoming_media.path = existing_media.path.clone();
    }
    // Keep an already downloaded sticker sound across re-derives: the raw
    // message has the keys, but the file on disk is the only copy once
    // fetched. A missing sound still downloads again.
    if let (
        Content::Sticker {
            audio: Some(old_audio),
            ..
        },
        Content::Sticker {
            audio: Some(new_audio),
            ..
        },
    ) = (existing, &mut *incoming)
        && old_audio.media.path.is_some()
    {
        new_audio.media.path = old_audio.media.path.clone();
    }
}

fn needs_stored_answer(content: &Content) -> bool {
    matches!(content, Content::Buttons { .. } | Content::List { .. }) && content.answer().is_none()
}

/// A buttons or list message decoded again (history replay, re-derive)
/// has no record of the answer sent from here; keep the one already stored.
fn keep_answer<'a>(stored: Option<&str>, content: &'a Content) -> std::borrow::Cow<'a, Content> {
    if !needs_stored_answer(content) {
        return std::borrow::Cow::Borrowed(content);
    }
    let same_kind =
        |stored: &Content| std::mem::discriminant(stored) == std::mem::discriminant(content);
    let stored = stored.and_then(|json| serde_json::from_str::<Content>(json).ok());
    stored
        .as_ref()
        .filter(|stored| same_kind(stored))
        .and_then(Content::answer)
        .filter(|answer| content.choice(answer).is_some())
        .and_then(|answer| content.with_answer(Some(answer.to_owned())))
        .map_or(std::borrow::Cow::Borrowed(content), std::borrow::Cow::Owned)
}

/// Keeps server poll tallies and our own selection across channel re-inserts
/// whose plaintext body carries only the poll definition.
fn keep_channel_poll_state(stored: Option<&str>, content: &mut Content, chat: &str) {
    if !crate::model::is_channel_id(chat) {
        return;
    }
    let Content::Poll {
        options: new_options,
        state: new_state,
        ..
    } = content
    else {
        return;
    };
    let Some(Content::Poll {
        options: old_options,
        state: old_state,
        ..
    }) = stored.and_then(|json| serde_json::from_str::<Content>(json).ok())
    else {
        return;
    };
    if old_options != *new_options {
        return;
    }
    if new_state.selected.is_empty() && !old_state.selected.is_empty() {
        new_state.selected = old_state.selected;
    }
    if new_state.counts.iter().all(|&count| count == 0)
        && old_state.counts.iter().any(|&count| count > 0)
    {
        new_state.counts = old_state.counts;
        new_state.voters = old_state.voters;
    }
}

/// History rows often omit reactions. Keep any already stored when the
/// incoming list is empty (wipe protection). A non-empty list is the
/// current snapshot, so write it unchanged.
fn merged_reactions(message: &Message, stored: Option<&str>) -> Vec<crate::model::Reaction> {
    if message.reactions.is_empty()
        && let Some(stored) = stored
    {
        return serde_json::from_str(stored).unwrap_or_default();
    }
    message.reactions.clone()
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS chats (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    last_activity INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    muted_until INTEGER,
    locked INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS messages (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    sender TEXT NOT NULL,
    sender_name TEXT,
    from_me INTEGER NOT NULL,
    timestamp INTEGER NOT NULL,
    content TEXT NOT NULL,
    status INTEGER NOT NULL DEFAULT 0,
    quoted TEXT,
    reactions TEXT NOT NULL DEFAULT '[]',
    edited INTEGER NOT NULL DEFAULT 0,
    raw BLOB,
    PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS messages_by_time ON messages (chat, timestamp);
CREATE INDEX IF NOT EXISTS messages_by_id ON messages (id);
CREATE TABLE IF NOT EXISTS contacts (
    id TEXT PRIMARY KEY,
    full_name TEXT,
    push_name TEXT
);
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS address_book (
    id TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS lids (
    lid TEXT PRIMARY KEY,
    pn TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS stickers (
    hash TEXT PRIMARY KEY,
    raw BLOB NOT NULL,
    last_used INTEGER NOT NULL DEFAULT 0,
    weight REAL NOT NULL DEFAULT 0,
    path TEXT,
    favorite INTEGER NOT NULL DEFAULT 0,
    favorite_at INTEGER NOT NULL DEFAULT 0,
    recent INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS group_receipts (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    recipient TEXT NOT NULL,
    expected INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 0,
    delivered_at INTEGER,
    read_at INTEGER,
    played_at INTEGER,
    PRIMARY KEY (chat, id, recipient)
);
CREATE TRIGGER IF NOT EXISTS delete_group_receipts AFTER DELETE ON messages BEGIN
    DELETE FROM group_receipts WHERE chat = OLD.chat AND id = OLD.id;
END;
";

const CHAT_COLUMNS: &str =
    "c.id, c.name, c.kind, c.last_activity, c.unread, c.archived, c.pinned, c.muted_until,
                    m.from_me, m.sender_name, m.content, m.status, m.sender, c.participants, c.read_only,
                    c.pinned_at, c.ephemeral_expiration, c.locked, c.admin, c.archive_uncertainty_token,
                    c.channel_meta, c.marked_unread";

const MIGRATIONS: &[(&str, &str, &str)] = &[
    ("chats", "channel_meta", "TEXT"),
    ("messages", "server_id", "INTEGER"),
    ("messages", "hd_image_parent", "TEXT"),
    ("chats", "archive_uncertain", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "archive_uncertainty_token", "TEXT"),
    ("chats", "archive_sequence", "INTEGER"),
    ("chats", "archive_local", "INTEGER"),
    ("messages", "thumbnail", "BLOB"),
    ("messages", "mentions", "TEXT NOT NULL DEFAULT '[]'"),
    ("chats", "participants", "TEXT NOT NULL DEFAULT '[]'"),
    ("chats", "read_only", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "forwarded", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "delivered_at", "INTEGER"),
    ("messages", "read_at", "INTEGER"),
    (
        "messages",
        "kind",
        "GENERATED ALWAYS AS (CASE WHEN json_valid(content) THEN json_extract(content, '$.kind') END) VIRTUAL",
    ),
    (
        "messages",
        "media_path",
        "GENERATED ALWAYS AS (CASE WHEN json_valid(content) THEN json_extract(content, '$.media.path') END) VIRTUAL",
    ),
    ("chats", "read_through", "INTEGER"),
    ("chats", "pending_read", "INTEGER"),
    ("chats", "marked_unread", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "ephemeral_expiration", "INTEGER"),
    ("chats", "ephemeral_setting_timestamp", "INTEGER"),
    ("chats", "pinned_at", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "pin_updated_at", "INTEGER"),
    ("chats", "mute_updated_at", "INTEGER"),
    ("chats", "locked", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "lock_updated_at", "INTEGER"),
    ("stickers", "favorite", "INTEGER NOT NULL DEFAULT 0"),
    ("stickers", "favorite_at", "INTEGER NOT NULL DEFAULT 0"),
    ("stickers", "recent", "INTEGER NOT NULL DEFAULT 1"),
    // When a disappearing message runs out, in seconds; null when it never does.
    ("messages", "expires_at", "INTEGER"),
    ("messages", "kept", "INTEGER NOT NULL DEFAULT 0"),
    ("chats", "admin", "INTEGER NOT NULL DEFAULT 0"),
];
const CHAT_JOIN: &str = "FROM chats c
             LEFT JOIN messages m ON m.chat = c.id AND m.rowid = (
                 SELECT rowid FROM messages WHERE chat = c.id
                 AND (kept != 0 OR expires_at IS NULL OR expires_at > unixepoch())
                 ORDER BY timestamp DESC, rowid DESC LIMIT 1
             )";

const MESSAGE_COLUMNS: &str = "id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, thumbnail, mentions, forwarded, delivered_at, read_at";

fn status_rank(status: Delivery) -> i64 {
    match status {
        Delivery::None => 0,
        Delivery::Pending => 1,
        Delivery::Sent => 2,
        Delivery::Delivered => 3,
        Delivery::Read => 4,
        Delivery::Played => 5,
        Delivery::Failed => 6,
    }
}

fn stamp_column(status: Delivery) -> Option<&'static str> {
    match status {
        Delivery::Delivered => Some("delivered_at"),
        Delivery::Read | Delivery::Played => Some("read_at"),
        _ => None,
    }
}

fn status_from_rank(rank: i64) -> Delivery {
    match rank {
        1 => Delivery::Pending,
        2 => Delivery::Sent,
        3 => Delivery::Delivered,
        4 => Delivery::Read,
        5 => Delivery::Played,
        6 => Delivery::Failed,
        _ => Delivery::None,
    }
}

fn kind_name(kind: ChatKind) -> &'static str {
    match kind {
        ChatKind::Direct => "direct",
        ChatKind::Group => "group",
        ChatKind::Broadcast => "broadcast",
    }
}

fn kind_from_name(name: &str) -> ChatKind {
    match name {
        "group" => ChatKind::Group,
        "broadcast" => ChatKind::Broadcast,
        _ => ChatKind::Direct,
    }
}

impl Archive {
    /// Unlocks the on-disk archive with its OS keyring key, migrating plaintext
    /// archives before their first encrypted use. Never falls back to plaintext.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let key = encryption::key_for(path)?;
        let archive = Self::open_with_key(path, &key)?;
        encryption::retire_handed_over_key(path);
        Ok(archive)
    }

    fn open_with_key(path: &Path, key: &[u8; 32]) -> anyhow::Result<Self> {
        Ok(Self::prepare(encryption::open(
            path,
            key,
            encryption::Database::Archive,
        )?)?)
    }

    #[cfg(any(test, feature = "benchmarks"))]
    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    #[cfg(test)]
    pub(crate) fn open_encrypted_for_test(path: &Path, key: &[u8; 32]) -> anyhow::Result<Self> {
        Self::open_with_key(path, key)
    }

    #[cfg(test)]
    pub(crate) fn execute_batch_for_test(&self, sql: &str) -> Result<()> {
        self.connection.execute_batch(sql)
    }

    fn prepare(connection: Connection) -> Result<Self> {
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        let transaction = connection.unchecked_transaction()?;
        transaction.execute_batch(SCHEMA)?;
        transaction.execute_batch(polls::SCHEMA)?;
        transaction.execute_batch(stars::SCHEMA)?;
        transaction.execute_batch(pins::SCHEMA)?;
        transaction.execute_batch(remote_deletions::SCHEMA)?;
        transaction.execute_batch(statuses::SCHEMA)?;
        for (table, column, definition) in MIGRATIONS {
            let columns = transaction
                .prepare(&format!("PRAGMA table_xinfo({table})"))?
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<Vec<_>>>()?;
            let exists = columns.iter().any(|name| name == column);
            if !exists {
                transaction.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {definition}"
                ))?;
            }
        }
        transaction.execute(
            "UPDATE chats SET archive_uncertainty_token = hex(randomblob(16))
             WHERE archive_uncertain != 0 AND archive_uncertainty_token IS NULL",
            [],
        )?;
        transaction.execute_batch(
            "CREATE INDEX IF NOT EXISTS messages_quoted_status ON messages(status, from_me)
             WHERE quoted IS NOT NULL AND raw IS NOT NULL;
             CREATE INDEX IF NOT EXISTS chats_archive_sequence ON chats(archive_sequence);
             CREATE INDEX IF NOT EXISTS messages_answer_parent ON messages(
                 chat, (CASE WHEN json_valid(quoted) THEN json_extract(quoted, '$.id') END), status)
             WHERE from_me = 1 AND quoted IS NOT NULL AND raw IS NOT NULL;
             CREATE INDEX IF NOT EXISTS group_receipts_recipient ON group_receipts(recipient);",
        )?;
        transaction.execute_batch(expiry::INDEX)?;
        transaction.execute_batch(&calls::schema())?;
        transaction.execute_batch(channels::SCHEMA)?;
        transaction.execute_batch(media::SCHEMA)?;
        transaction.execute_batch(
            "CREATE INDEX IF NOT EXISTS messages_hd_image_parent
             ON messages (chat, hd_image_parent)
             WHERE hd_image_parent IS NOT NULL;
             CREATE TRIGGER IF NOT EXISTS delete_hd_copies AFTER DELETE ON messages
             WHEN OLD.hd_image_parent IS NULL BEGIN
                 DELETE FROM messages
                 WHERE chat = OLD.chat AND hd_image_parent = OLD.id
                   AND sender = OLD.sender AND from_me = OLD.from_me;
             END;",
        )?;
        transaction.commit()?;
        connection.set_prepared_statement_cache_capacity(CACHED_STATEMENTS);
        let archive = Self { connection };
        let started = std::time::Instant::now();
        let lids = archive.lids()?;
        for (lid, pn) in &lids {
            archive.put_lid(lid, pn)?;
        }
        log::info!(
            "startup lid replay: {} mappings in {:?}",
            lids.len(),
            started.elapsed()
        );
        Ok(archive)
    }

    /// Starts a batch of writes that commit together. A savepoint, so a batch
    /// nests in another and in the archive's own multi-statement writes.
    /// A failed statement inside it still fails alone, as without a batch.
    pub(crate) fn begin_batch(&self) -> Result<()> {
        self.connection.execute_batch(&format!("SAVEPOINT {BATCH}"))
    }

    /// Commits the batch begun last, or rolls it back if that fails. Also
    /// fails when SQLite already rolled the whole transaction back after an
    /// I/O or disk-full error.
    pub(crate) fn commit_batch(&self) -> Result<()> {
        let released = self.connection.execute_batch(&format!("RELEASE {BATCH}"));
        if released.is_err() {
            self.rollback_batch();
        }
        released
    }

    pub(crate) fn rollback_batch(&self) {
        let _ = self
            .connection
            .execute_batch(&format!("ROLLBACK TO {BATCH}; RELEASE {BATCH}"));
    }

    /// Runs `work` as one unit: all of its writes or none.
    pub fn atomic<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        self.begin_batch()?;
        match work() {
            Ok(value) => {
                self.commit_batch()?;
                Ok(value)
            }
            Err(error) => {
                self.rollback_batch();
                Err(error)
            }
        }
    }

    /// Creates a chat or replaces a phone-number title with a better name.
    pub fn upsert_chat(&self, chat: &Chat) -> Result<()> {
        let channel_meta = chat
            .channel
            .as_ref()
            .and_then(|info| serde_json::to_string(info).ok());
        self.connection.execute(
            "INSERT INTO chats (id, name, kind, last_activity, unread, archived, pinned, muted_until, pinned_at, channel_meta, marked_unread)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                last_activity = MAX(last_activity, excluded.last_activity),
                archived = CASE WHEN archive_sequence IS NULL THEN excluded.archived ELSE archived END,
                pinned = CASE WHEN pin_updated_at IS NULL THEN excluded.pinned ELSE pinned END,
                pinned_at = CASE WHEN pin_updated_at IS NULL THEN excluded.pinned_at ELSE pinned_at END,
                muted_until = CASE WHEN mute_updated_at IS NULL THEN excluded.muted_until ELSE muted_until END,
                channel_meta = COALESCE(excluded.channel_meta, channel_meta)",
            params![
                chat.id,
                chat.name,
                kind_name(chat.kind),
                chat.last_activity,
                chat.unread,
                chat.archived,
                chat.pinned,
                chat.muted_until,
                chat.pinned_at,
                channel_meta,
                chat.marked_unread,
            ],
        )?;
        Ok(())
    }

    pub fn ensure_chat(&self, id: &str, name: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO chats (id, name, kind) VALUES (?1, ?2, ?3)",
            params![id, name, kind_name(ChatKind::from_id(id))],
        )?;
        Ok(())
    }

    pub fn set_group_info(
        &self,
        id: &str,
        name: Option<&str>,
        participants: &[String],
        read_only: bool,
    ) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET name = COALESCE(?2, name), participants = ?3, read_only = ?4 WHERE id = ?1",
            params![
                id,
                name,
                serde_json::to_string(participants).unwrap_or_else(|_| "[]".into()),
                read_only
            ],
        )?;
        Ok(())
    }

    /// Records whether this account administers a group, which decides who may
    /// change its settings.
    pub fn set_group_admin(&self, id: &str, admin: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET admin = ?2 WHERE id = ?1",
            params![id, admin],
        )?;
        Ok(())
    }

    pub fn rename_chat(&self, id: &str, name: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn set_archived(&self, id: &str, archived: bool) -> Result<()> {
        self.set_archived_checked(id, archived).map(|_| ())
    }

    pub(crate) fn set_archived_checked(&self, id: &str, archived: bool) -> Result<bool> {
        let changed = self.connection.execute(
            "UPDATE chats SET archived = ?2 WHERE id = ?1",
            params![id, archived],
        )?;
        Ok(changed != 0)
    }

    pub(crate) fn archive_intent(&self, id: &str) -> Result<Option<ArchiveIntent>> {
        self.connection
            .query_row(
                "SELECT archive_sequence, archived, archive_local FROM chats
             WHERE id = ?1 AND archive_sequence IS NOT NULL",
                [id],
                |row| {
                    Ok(ArchiveIntent {
                        sequence: row.get(0)?,
                        archived: row.get(1)?,
                        local: row.get(2)?,
                    })
                },
            )
            .optional()
    }

    pub(crate) fn observe_archived(&self, id: &str, archived: bool, local: bool) -> Result<bool> {
        self.atomic(|| {
            let sequence: i64 = self.connection.query_row(
                "SELECT COALESCE(MAX(archive_sequence), 0) FROM chats", [], |row| row.get(0),
            )?;
            let sequence = sequence.checked_add(1).ok_or(rusqlite::Error::IntegralValueOutOfRange(0, sequence))?;
            Ok(self.connection.execute(
                "UPDATE chats SET archived = ?2, archive_sequence = ?3, archive_local = ?4 WHERE id = ?1",
                params![id, archived, sequence, local],
            )? != 0)
        })
    }

    pub(crate) fn observe_remote_archived(
        &self,
        id: &str,
        name: &str,
        archived: bool,
    ) -> Result<()> {
        self.atomic(|| {
            self.ensure_chat(id, name)?;
            if !self.observe_archived(id, archived, false)? {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            Ok(())
        })
    }

    pub(crate) fn has_uncertain_archives(&self) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM chats WHERE archive_uncertain != 0)",
            [],
            |row| row.get(0),
        )
    }

    #[cfg(test)]
    pub(crate) fn archive_uncertainty(&self, id: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT archive_uncertainty_token FROM chats WHERE id = ?1 AND archive_uncertain != 0",
                [id],
                |row| row.get(0),
            )
            .optional()
    }

    pub(crate) fn acknowledge_archive_uncertainty(&self, id: &str, token: &str) -> Result<bool> {
        Ok(self.connection.execute(
            "UPDATE chats SET archive_uncertain = 0, archive_uncertainty_token = NULL
             WHERE id = ?1 AND archive_uncertain != 0 AND archive_uncertainty_token = ?2 AND locked = 0",
            params![id, token],
        )? != 0)
    }

    pub(crate) fn mark_archive_uncertain(&self, id: &str) -> Result<bool> {
        Ok(self.connection.execute(
            "UPDATE chats SET archive_uncertain = 1, archive_uncertainty_token = hex(randomblob(16)) WHERE id = ?1",
            [id],
        )? != 0)
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<()> {
        self.set_pinned_at(id, pinned, jiff::Timestamp::now().as_millisecond())
    }

    /// Apply app-state in timestamp order. A later history chunk has no state
    /// version and must not overwrite a pin/unpin already received from sync.
    pub fn set_pinned_at(&self, id: &str, pinned: bool, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET pinned = ?2, pinned_at = CASE WHEN ?2 THEN ?3 ELSE 0 END,
                pin_updated_at = ?3 WHERE id = ?1
                AND (pin_updated_at IS NULL OR pin_updated_at <= ?3)",
            params![id, pinned, timestamp],
        )?;
        Ok(())
    }

    pub fn set_muted(&self, id: &str, until: Option<i64>) -> Result<()> {
        self.set_muted_at(id, until, jiff::Timestamp::now().as_millisecond())
    }
    /// Keep mute/unmute actions across history replay, including actions that
    /// precede the initial chat snapshot and older app-state replay.
    pub fn set_muted_at(&self, id: &str, until: Option<i64>, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET muted_until = ?2, mute_updated_at = ?3 WHERE id = ?1
                AND (mute_updated_at IS NULL OR mute_updated_at <= ?3)",
            params![id, until, timestamp],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn set_locked(&self, id: &str, locked: bool) -> Result<()> {
        self.set_locked_at(id, locked, jiff::Timestamp::now().as_millisecond())
    }

    /// Records history metadata only until app-state provides its version.
    pub fn set_locked_snapshot(&self, id: &str, locked: bool) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET locked = ?2 WHERE id = ?1 AND lock_updated_at IS NULL",
            params![id, locked],
        )?;
        Ok(())
    }

    /// Apply lock state in timestamp order, like pin and mute, so an old
    /// replay cannot undo a lock change just received from the phone.
    pub fn set_locked_at(&self, id: &str, locked: bool, timestamp: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE chats SET locked = ?2, lock_updated_at = ?3 WHERE id = ?1
                AND (lock_updated_at IS NULL OR lock_updated_at <= ?3)",
            params![id, locked, timestamp],
        )?;
        Ok(())
    }

    /// Applies disappearing-message metadata unless a newer setting is stored.
    pub fn set_ephemeral(&self, id: &str, expiration: u32, setting_timestamp: i64) -> Result<bool> {
        Ok(self.connection.execute(
            "UPDATE chats SET ephemeral_expiration = ?2, ephemeral_setting_timestamp = ?3
             WHERE id = ?1 AND (ephemeral_setting_timestamp IS NULL OR ephemeral_setting_timestamp <= ?3)",
            params![id, expiration, setting_timestamp],
        )? > 0)
    }

    /// Returns the chat timer, including zero for an explicitly disabled timer.
    pub fn ephemeral_expiration(&self, id: &str) -> Result<Option<u32>> {
        self.connection
            .query_row(
                "SELECT ephemeral_expiration FROM chats WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    pub fn chats(&self) -> Result<Vec<Chat>> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {CHAT_COLUMNS} {CHAT_JOIN} ORDER BY c.last_activity DESC"
        ))?;
        let rows = statement.query_map([], row::chat_from_row)?;
        rows.collect()
    }

    pub fn chat(&self, id: &str) -> Result<Option<Chat>> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {CHAT_COLUMNS} {CHAT_JOIN} WHERE c.id = ?1"
        ))?;
        statement
            .query_row(params![id], row::chat_from_row)
            .optional()
    }

    /// Name and stored kind for one chat, without the last-message join
    /// `chat` pays for. Enough for callers that only check existence.
    pub fn chat_name_kind(&self, id: &str) -> Result<Option<(String, String)>> {
        self.connection
            .query_row("SELECT name, kind FROM chats WHERE id = ?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
    }

    pub fn has_message(&self, chat: &str, id: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2)",
            params![chat, id],
            |row| row.get(0),
        )
    }

    pub fn sender_collision(&self, message: &Message) -> Result<bool> {
        self.sender_collision_for(&message.chat, &message.id, &message.sender, message.from_me)
    }

    pub fn sender_collision_for(
        &self,
        chat: &str,
        id: &str,
        incoming_sender: &str,
        incoming_from_me: bool,
    ) -> Result<bool> {
        if !chat.ends_with("@g.us") {
            return Ok(false);
        }
        let stored: Option<(String, bool)> = self
            .connection
            .query_row(
                "SELECT sender, from_me FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((sender, from_me)) = stored else {
            return Ok(false);
        };
        if from_me != incoming_from_me {
            return Ok(true);
        }
        if from_me || sender == incoming_sender {
            return Ok(false);
        }
        let canonical = |id: &str| -> Result<String> {
            if let Some(lid) = id.strip_suffix("@lid") {
                let pn: Option<String> = self
                    .connection
                    .query_row("SELECT pn FROM lids WHERE lid = ?1", [lid], |row| {
                        row.get(0)
                    })
                    .optional()?;
                if let Some(pn) = pn {
                    return Ok(format!("{pn}@s.whatsapp.net"));
                }
            }
            Ok(id.to_owned())
        };
        Ok(canonical(&sender)? != canonical(incoming_sender)?)
    }

    /// Upserts a message, preserves the furthest delivery state, and updates
    /// chat activity. `raw` contains attachment metadata.
    pub fn insert_message(&self, message: &Message, raw: Option<&[u8]>) -> Result<()> {
        self.insert_message_with_expiry(message, raw, None)
            .map(drop)
    }

    /// Upserts the message and its deadline in one statement. Returns whether
    /// the stored row can be shown; an overdue row remains pending cleanup.
    pub(crate) fn insert_message_with_expiry(
        &self,
        message: &Message,
        raw: Option<&[u8]>,
        expiration: Option<u32>,
    ) -> Result<bool> {
        if self.sender_collision(message)? {
            return Ok(false);
        }
        let expires_at = expiration_deadline(message.timestamp, expiration);
        // One read for everything the merge needs; SQLite compares the raw
        // blobs, so the stored one is never copied out.
        let existing: Option<StoredMessageProjection> = self
            .connection
            .prepare_cached(
                "SELECT status, content, edited, raw = ?3, mentions, reactions FROM messages WHERE chat = ?1 AND id = ?2",
            )?
            .query_row(params![message.chat, message.id, raw], |row| {
                Ok(StoredMessageProjection {
                    status: row.get(0)?,
                    content: row.get(1)?,
                    edited: row.get(2)?,
                    same_raw: row.get::<_, Option<bool>>(3)?.unwrap_or(false),
                    mentions: row.get(4)?,
                    reactions: row.get(5)?,
                })
            })
            .optional()?;
        let status = match existing.as_ref().map(|row| row.status) {
            Some(rank)
                if rank == status_rank(Delivery::Failed)
                    && matches!(
                        message.status,
                        Delivery::Sent | Delivery::Delivered | Delivery::Read | Delivery::Played
                    ) =>
            {
                status_rank(message.status)
            }
            Some(rank)
                if message.status != Delivery::Failed && rank > status_rank(message.status) =>
            {
                rank
            }
            _ => status_rank(message.status),
        };
        let reactions = merged_reactions(message, existing.as_ref().map(|row| &*row.reactions));
        let mut content =
            keep_answer(existing.as_ref().map(|row| &*row.content), &message.content).into_owned();
        keep_channel_poll_state(
            existing.as_ref().map(|row| &*row.content),
            &mut content,
            &message.chat,
        );
        let mut edited = message.edited;
        let mut mentions = serde_json::to_string(&message.mentions).unwrap_or_default();
        if let Some(existing) = existing
            && let Ok(existing_content) = serde_json::from_str::<Content>(&existing.content)
        {
            let same_raw = existing.same_raw;
            let stale_body = !matches!(&content, Content::Revoked)
                && (matches!(&existing_content, Content::Revoked)
                    || existing.edited && !message.edited);
            if stale_body && crate::model::is_channel_id(&message.chat) {
                // A delayed channel page can carry the original attachment keys too.
                return Ok(true);
            }
            if same_raw && stale_body {
                content = existing_content;
                edited = existing.edited;
                mentions = existing.mentions;
            } else if same_raw {
                preserve_media_path(&existing_content, &mut content);
            }
        }
        let visible: bool = self.connection.prepare_cached(
             "INSERT INTO messages (chat, id, sender, sender_name, from_me, timestamp, content, status, quoted, reactions, edited, raw, thumbnail, mentions, forwarded, delivered_at, read_at, expires_at, kept)
              VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
                  CASE WHEN ?18 IS NOT NULL THEN COALESCE(
                      (SELECT kept FROM message_keeps WHERE chat = ?1 AND id = ?2), 0
                  ) ELSE 0 END)
             ON CONFLICT(chat, id) DO UPDATE SET
                sender_name = COALESCE(excluded.sender_name, sender_name),
                content = excluded.content,
                status = excluded.status,
                quoted = COALESCE(excluded.quoted, quoted),
                reactions = excluded.reactions,
                 edited = ?19,
                raw = COALESCE(excluded.raw, raw),
                thumbnail = COALESCE(excluded.thumbnail, thumbnail),
                mentions = excluded.mentions,
                forwarded = excluded.forwarded,
                delivered_at = COALESCE(delivered_at, excluded.delivered_at),
                 read_at = COALESCE(read_at, excluded.read_at),
                 expires_at = COALESCE(expires_at, excluded.expires_at),
                 kept = CASE WHEN expires_at IS NULL AND excluded.expires_at IS NOT NULL
                             THEN excluded.kept ELSE kept END
              RETURNING kept != 0 OR expires_at IS NULL OR expires_at > unixepoch()",
        )?
        .query_row(params![
            message.chat,
            message.id,
            message.sender,
            message.sender_name,
            message.from_me,
            message.timestamp,
            serde_json::to_string(&content).unwrap_or_default(),
            status,
            message
                .quoted
                .as_ref()
                .map(|quoted| serde_json::to_string(quoted).unwrap_or_default()),
            serde_json::to_string(&reactions).unwrap_or_default(),
            edited,
            raw,
            message.thumbnail.as_deref(),
            mentions,
            message.forwarded,
            message.delivered_at,
            message.read_at,
            expires_at,
            edited,
        ], |row| row.get(0))?;
        if visible && !matches!(message.content, Content::System { .. }) {
            self.connection
                .prepare_cached(
                    "UPDATE chats SET last_activity = MAX(last_activity, ?2) WHERE id = ?1",
                )?
                .execute(params![message.chat, message.timestamp])?;
        }
        Ok(visible)
    }

    /// Returns up to `limit` messages before an optional timestamp/id boundary,
    /// in ascending order.
    #[cfg(test)]
    pub fn messages(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {MESSAGE_COLUMNS}
             FROM messages
             WHERE chat = ?1 AND (kept != 0 OR expires_at IS NULL OR expires_at > unixepoch())
             AND (timestamp < ?2 OR (timestamp = ?2 AND rowid <
                 (SELECT rowid FROM messages WHERE chat = ?1 AND id = ?3)))
             ORDER BY timestamp DESC, rowid DESC
             LIMIT ?4"
        ))?;
        let (before_time, before_id) = before.unwrap_or((i64::MAX, ""));
        let rows = statement
            .query_map(params![chat, before_time, before_id, limit as i64], |row| {
                row::message_from_row(chat, row)
            })?;
        let mut messages: Vec<Message> = rows.collect::<Result<_>>()?;
        messages.reverse();
        Ok(messages)
    }

    pub fn visible_messages(
        &self,
        chat: &str,
        before: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {MESSAGE_COLUMNS}
             FROM messages
             WHERE chat = ?1 AND (kept != 0 OR expires_at IS NULL OR expires_at > unixepoch())
             AND (timestamp < ?2 OR (timestamp = ?2 AND rowid <
                 (SELECT rowid FROM messages WHERE chat = ?1 AND id = ?3)))
             AND (hd_image_parent IS NULL OR NOT EXISTS (
                 SELECT 1 FROM messages parent
                 WHERE parent.chat = messages.chat AND parent.id = messages.hd_image_parent
                   AND parent.sender = messages.sender AND parent.from_me = messages.from_me
                   AND parent.kind IN ('image', 'revoked')
                   AND parent.hd_image_parent IS NULL
                   AND ABS(parent.timestamp - messages.timestamp) <= 120
             ))
             ORDER BY timestamp DESC, rowid DESC
             LIMIT ?4"
        ))?;
        let (before_time, before_id) = before.unwrap_or((i64::MAX, ""));
        let rows = statement
            .query_map(params![chat, before_time, before_id, limit as i64], |row| {
                row::message_from_row(chat, row)
            })?;
        let mut messages: Vec<Message> = rows.collect::<Result<_>>()?;
        messages.reverse();
        Ok(messages)
    }

    /// Returns messages from `from` through `before`, ascending and limited.
    pub fn messages_range(
        &self,
        chat: &str,
        from: i64,
        before: (i64, &str),
        limit: usize,
    ) -> Result<Vec<Message>> {
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT {MESSAGE_COLUMNS}
             FROM messages
             WHERE chat = ?1 AND (kept != 0 OR expires_at IS NULL OR expires_at > unixepoch())
             AND timestamp >= ?2 AND (timestamp < ?3 OR (timestamp = ?3 AND rowid <
                 (SELECT rowid FROM messages WHERE chat = ?1 AND id = ?4)))
             AND (hd_image_parent IS NULL OR NOT EXISTS (
                 SELECT 1 FROM messages parent
                 WHERE parent.chat = messages.chat AND parent.id = messages.hd_image_parent
                   AND parent.sender = messages.sender AND parent.from_me = messages.from_me
                   AND parent.kind IN ('image', 'revoked')
                   AND parent.hd_image_parent IS NULL
                   AND ABS(parent.timestamp - messages.timestamp) <= 120
             ))
             ORDER BY timestamp ASC, rowid ASC
             LIMIT ?5"
        ))?;
        let rows = statement.query_map(
            params![chat, from, before.0, before.1, limit as i64],
            |row| row::message_from_row(chat, row),
        )?;
        rows.collect()
    }

    /// Returns raw messages for re-deriving fields in newer versions.
    #[cfg(test)]
    pub fn rows_with_raw(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self
            .connection
            .prepare("SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    /// Pending quoted replies used to recover interrupted interactive sends.
    pub fn pending_quoted_messages(&self) -> Result<Vec<PendingQuotedMessage>> {
        let mut statement = self.connection.prepare(
            "SELECT chat, id, quoted, raw FROM messages WHERE status = ?1 AND from_me = 1 AND quoted IS NOT NULL AND raw IS NOT NULL"
        )?;
        let rows = statement.query_map(params![status_rank(Delivery::Pending)], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Vec<u8>>(3)?,
            ))
        })?;
        Ok(rows
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(chat, id, quoted, raw)| {
                let quoted = serde_json::from_str::<crate::model::Quoted>(&quoted)
                    .ok()?
                    .id;
                Some((chat, id, quoted, raw))
            })
            .collect())
    }

    /// Failed quoted replies: used only to clear an earlier attempt when retrying.
    pub fn failed_quoted_messages(
        &self,
        chat: &str,
        quoted_id: &str,
    ) -> Result<Vec<FailedQuotedMessage>> {
        let mut statement = self.connection.prepare(
            "SELECT id, raw FROM messages WHERE chat = ?1 AND status = ?2 AND from_me = 1 AND quoted IS NOT NULL AND raw IS NOT NULL
             AND (CASE WHEN json_valid(quoted) THEN json_extract(quoted, '$.id') END) = ?3"
        )?;
        let rows = statement.query_map(
            params![chat, status_rank(Delivery::Failed), quoted_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        rows.collect()
    }

    /// Accepted responses whose completion callback may have been lost on exit.
    pub fn confirmed_quoted_messages(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        let mut statement = self.connection.prepare(
            "SELECT m.chat, parent.id, m.raw FROM messages m
             JOIN messages parent ON parent.chat = m.chat AND parent.id =
                 (CASE WHEN json_valid(m.quoted) THEN json_extract(m.quoted, '$.id') END)
             WHERE m.from_me = 1 AND m.status BETWEEN ?1 AND ?2
                 AND m.quoted IS NOT NULL AND m.raw IS NOT NULL
                 AND (CASE WHEN json_valid(parent.content) THEN json_extract(parent.content, '$.kind') END) IN ('buttons', 'list')
                 AND (CASE WHEN json_valid(parent.content) THEN json_extract(parent.content, '$.answered') END) IS NULL"
        )?;
        let rows = statement.query_map(
            params![status_rank(Delivery::Sent), status_rank(Delivery::Played)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )?;
        rows.collect()
    }

    /// Accepted responses to a parent that may arrive after the response.
    pub fn confirmed_answers_for(&self, chat: &str, parent: &str) -> Result<Vec<Vec<u8>>> {
        let mut statement = self.connection.prepare(
            "SELECT raw FROM messages WHERE chat = ?1 AND from_me = 1
             AND status BETWEEN ?3 AND ?4 AND quoted IS NOT NULL AND raw IS NOT NULL
             AND (CASE WHEN json_valid(quoted) THEN json_extract(quoted, '$.id') END) = ?2",
        )?;
        let rows = statement.query_map(
            params![
                chat,
                parent,
                status_rank(Delivery::Sent),
                status_rank(Delivery::Played)
            ],
            |row| row.get(0),
        )?;
        rows.collect()
    }

    pub fn delete_message(&self, chat: &str, id: &str) -> Result<bool> {
        let chat = &*self.resolve_chat(chat)?;
        let deleted = self.connection.execute(
            "DELETE FROM messages WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )?;
        Ok(deleted > 0)
    }

    pub fn message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        let chat = &*self.resolve_chat(chat)?;
        self.connection
            .prepare_cached(&format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages WHERE chat = ?1 AND id = ?2"
            ))?
            .query_row(params![chat, id], |row| row::message_from_row(chat, row))
            .optional()
    }

    /// Returns the earliest message for phone-history requests.
    pub fn oldest(&self, chat: &str) -> Result<Option<Message>> {
        let id: Option<String> = self
            .connection
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1 ORDER BY timestamp ASC, rowid ASC LIMIT 1",
                params![chat],
                |row| row.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.message(chat, &id),
            None => Ok(None),
        }
    }

    /// Returns a message's raw protobuf for attachment downloads.
    pub fn raw(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>> {
        self.raw_exact(&self.resolve_chat(chat)?, id)
    }

    fn raw_exact(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>> {
        self.connection
            .query_row(
                "SELECT raw FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    /// Advances delivery state, except that `Failed` may replace it. Stores the
    /// first timestamp for each delivery stage.
    pub fn set_status(&self, chat: &str, id: &str, status: Delivery, at: i64) -> Result<bool> {
        let chat = &*self.resolve_chat(chat)?;
        let rank = status_rank(status);
        let changed = if status == Delivery::Failed {
            self.connection
                .prepare_cached("UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2")?
                .execute(params![chat, id, rank])?
        } else if let Some(column) = stamp_column(status) {
            self.connection
                .prepare_cached(&format!(
                    "UPDATE messages SET status = ?3, {column} = COALESCE({column}, ?4)
                     WHERE chat = ?1 AND id = ?2 AND status < ?3"
                ))?
                .execute(params![chat, id, rank, at])?
        } else {
            self.connection
                .prepare_cached(
                    "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND status < ?3",
                )?
                .execute(params![chat, id, rank])?
        };
        Ok(changed > 0)
    }

    /// Advances outgoing messages through `timestamp` to `status` and returns changed ids.
    pub fn advance_statuses(
        &self,
        chat: &str,
        up_to: i64,
        status: Delivery,
        at: i64,
    ) -> Result<Vec<String>> {
        let rank = status_rank(status);
        let mut statement = self.connection.prepare(
            "SELECT id FROM messages WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status > 0 AND status < ?3",
        )?;
        let ids: Vec<String> = statement
            .query_map(params![chat, up_to, rank], |row| row.get(0))?
            .collect::<Result<_>>()?;
        if let Some(column) = stamp_column(status) {
            self.connection.execute(
                &format!(
                    "UPDATE messages SET status = ?3, {column} = COALESCE({column}, ?4)
                     WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status > 0 AND status < ?3"
                ),
                params![chat, up_to, rank, at],
            )?;
        } else {
            self.connection.execute(
                "UPDATE messages SET status = ?3 WHERE chat = ?1 AND from_me = 1 AND timestamp <= ?2 AND status > 0 AND status < ?3",
                params![chat, up_to, rank],
            )?;
        }
        Ok(ids)
    }

    pub fn set_content(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        edited: bool,
    ) -> Result<bool> {
        let chat = &*self.resolve_chat(chat)?;
        let changed = self.connection.execute(
            "UPDATE messages SET content = ?3, edited = ?4 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                edited
            ],
        )?;
        Ok(changed > 0)
    }

    /// Replaces an edited text body and its mention metadata.
    pub fn set_edited_text(
        &self,
        chat: &str,
        id: &str,
        content: &Content,
        mentions: &[crate::model::MentionRef],
    ) -> Result<bool> {
        let chat = &*self.resolve_chat(chat)?;
        let changed = self.connection.execute(
            "UPDATE messages SET content = ?3, mentions = ?4, edited = 1 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(content).unwrap_or_default(),
                serde_json::to_string(mentions).unwrap_or_default(),
            ],
        )?;
        Ok(changed > 0)
    }

    /// Upserts a reaction, or removes it when the emoji is empty.
    pub fn set_reaction(
        &self,
        chat: &str,
        id: &str,
        sender: &str,
        from_me: bool,
        emoji: &str,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        message
            .reactions
            .retain(|reaction| reaction.sender != sender);
        if !emoji.is_empty() {
            message.reactions.push(crate::model::Reaction {
                sender: sender.to_owned(),
                from_me,
                emoji: emoji.to_owned(),
                count: None,
            });
        }
        self.connection.execute(
            "UPDATE messages SET reactions = ?3 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(&message.reactions).unwrap_or_default()
            ],
        )?;
        Ok(Some(message))
    }

    /// Clears all archived data during unlinking.
    pub fn clear(&self) -> Result<()> {
        self.connection
            .execute_batch("PRAGMA synchronous = FULL;")?;
        let clear = (|| {
            let transaction = self.connection.unchecked_transaction()?;
            transaction.execute_batch(
                "DELETE FROM remote_deletions; DELETE FROM expiry_media_cleanup; DELETE FROM message_keeps; DELETE FROM poll_history; DELETE FROM poll_votes; DELETE FROM polls; DELETE FROM group_receipts; DELETE FROM messages; DELETE FROM chats; DELETE FROM contacts; DELETE FROM address_book; DELETE FROM meta WHERE key <> 'logout_cleanup_required'; DELETE FROM lids; DELETE FROM stickers;",
            )?;
            transaction.commit()
        })();
        let restore = self
            .connection
            .execute_batch("PRAGMA synchronous = NORMAL;");
        clear?;
        restore?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod sticker_tests {
    use super::*;
    use crate::model::{Content, Delivery, Media, MediaState};

    fn sticker(chat: &str, id: &str, timestamp: i64, path: Option<&str>) -> Message {
        Message {
            id: id.into(),
            chat: chat.into(),
            sender: chat.into(),
            sender_name: None,
            from_me: true,
            timestamp,
            content: Content::Sticker {
                media: Media {
                    mime: "image/webp".into(),
                    size: 10,
                    width: Some(512),
                    height: Some(512),
                    path: path.map(std::path::PathBuf::from),
                    state: MediaState::Idle,
                    view_once: false,
                },
                animated: false,
                audio: None,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    #[test]
    fn phone_stickers_keep_the_latest_use_and_their_file() {
        let archive = Archive::in_memory().expect("opens");
        archive
            .upsert_phone_sticker("aa", b"one", 100, 0.5)
            .expect("stored");
        archive
            .upsert_phone_sticker("bb", b"two", 300, 0.1)
            .expect("stored");
        // Older repeated use does not lower the last-used time.
        archive
            .upsert_phone_sticker("aa", b"one", 50, 0.9)
            .expect("stored");
        let list = archive.phone_stickers(10).expect("lists");
        assert_eq!(
            list.iter().map(|s| s.hash.as_str()).collect::<Vec<_>>(),
            ["bb", "aa"]
        );
        assert_eq!(list[1].last_used, 100);
        assert!(list.iter().all(|s| s.path.is_none()));
        archive
            .set_sticker_path("aa", Path::new("/tmp/aa.webp"))
            .expect("filed");
        let list = archive.phone_stickers(10).expect("lists");
        assert_eq!(list[1].path.as_deref(), Some(Path::new("/tmp/aa.webp")));
    }

    #[test]
    fn favorite_time_never_prevents_removing_an_older_recent_sticker() {
        let archive = Archive::in_memory().unwrap();
        for favorite_first in [false, true] {
            let hash = favorite_first.to_string();
            if favorite_first {
                archive
                    .set_phone_sticker_favorite(&hash, b"meta", 100, true)
                    .unwrap();
            }
            archive
                .upsert_phone_sticker(&hash, b"meta", 90, 1.0)
                .unwrap();
            if !favorite_first {
                archive
                    .set_phone_sticker_favorite(&hash, b"meta", 100, true)
                    .unwrap();
            }
            archive
                .remove_recent_phone_sticker(&hash, Some(90))
                .unwrap();
        }
        let listed = archive.phone_stickers(10).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|s| s.favorite && !s.recent));
    }

    #[test]
    fn phone_sticker_favorite_and_recent_flags_are_independent() {
        let archive = Archive::in_memory().expect("opens");
        archive
            .set_phone_sticker_favorite("fav", b"meta", 100, true)
            .expect("stored");
        archive
            .upsert_phone_sticker("both", b"meta", 90, 1.0)
            .expect("stored");
        archive
            .set_phone_sticker_favorite("both", b"meta", 80, true)
            .expect("stored");
        let list = archive.phone_stickers(10).expect("lists");
        let flags: Vec<(&str, bool, bool)> = list
            .iter()
            .map(|s| (s.hash.as_str(), s.recent, s.favorite))
            .collect();
        assert_eq!(flags, [("fav", false, true), ("both", true, true)]);

        // A removal older than the entry keeps it; at its time it drops.
        archive
            .remove_recent_phone_sticker("both", Some(50))
            .expect("removed");
        assert_eq!(archive.phone_stickers(10).expect("lists").len(), 2);
        archive
            .remove_recent_phone_sticker("both", Some(90))
            .expect("removed");
        let list = archive.phone_stickers(10).expect("lists");
        assert_eq!(
            list.iter()
                .map(|s| (s.hash.as_str(), s.recent, s.favorite))
                .collect::<Vec<_>>(),
            [("fav", false, true), ("both", false, true)]
        );

        // Unfavoriting a non-recent sticker drops it from the list entirely.
        archive
            .set_phone_sticker_favorite("fav", b"meta", 100, false)
            .expect("stored");
        let list = archive.phone_stickers(10).expect("lists");
        assert_eq!(
            list.iter().map(|s| s.hash.as_str()).collect::<Vec<_>>(),
            ["both"]
        );
    }

    #[test]
    fn unfetched_stickers_are_listed_for_the_picker_and_fetched_ones_are_not() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&sticker("a@s.whatsapp.net", "s1", 10, None), Some(b"raw"))
            .expect("inserted");
        archive
            .insert_message(
                &sticker("a@s.whatsapp.net", "s2", 20, Some("/nowhere/s2.webp")),
                Some(b"raw"),
            )
            .expect("inserted");
        archive
            .insert_message(
                &Message {
                    from_me: false,
                    ..sticker("a@s.whatsapp.net", "received", 30, None)
                },
                Some(b"raw"),
            )
            .expect("received");
        let missing = archive.stickers_without_file(10).expect("lists");
        assert_eq!(
            missing,
            vec![("a@s.whatsapp.net".to_owned(), "s1".to_owned())]
        );
        // Exclude missing local files.
        assert!(archive.recent_stickers(10).expect("lists").is_empty());
    }

    #[test]
    fn recent_stickers_skip_sends_without_a_raw_message() {
        let file = std::env::temp_dir().join(format!("zaptide-recent-{}.webp", std::process::id()));
        std::fs::write(&file, b"webp").expect("file");
        let path = file.to_str().expect("utf-8");
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(
                &sticker("a@s.whatsapp.net", "s1", 10, Some(path)),
                Some(b"raw"),
            )
            .expect("inserted");
        // A newer pending send of the same picker file has no raw message yet.
        archive
            .insert_message(&sticker("a@s.whatsapp.net", "s2", 20, Some(path)), None)
            .expect("inserted");
        let received =
            std::env::temp_dir().join(format!("zaptide-received-{}.webp", std::process::id()));
        std::fs::write(&received, b"received").expect("file");
        archive
            .insert_message(
                &Message {
                    from_me: false,
                    ..sticker("a@s.whatsapp.net", "received", 30, received.to_str())
                },
                Some(b"raw"),
            )
            .expect("received");
        let recent = archive.recent_stickers(10).expect("lists");
        std::fs::remove_file(&file).ok();
        std::fs::remove_file(&received).ok();
        assert_eq!(recent.len(), 1);
    }

    #[test]
    fn recent_stickers_apply_limit_after_filtering_missing_files() {
        let dir = std::env::temp_dir();
        let older = dir.join(format!("zaptide-recent-older-{}.webp", std::process::id()));
        let newer = dir.join(format!("zaptide-recent-newer-{}.webp", std::process::id()));
        let missing = dir.join(format!(
            "zaptide-recent-missing-{}.webp",
            std::process::id()
        ));
        std::fs::write(&older, b"older").expect("file");
        std::fs::write(&newer, b"newer").expect("file");
        let _ = std::fs::remove_file(&missing);
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        for (id, timestamp, path) in [("s1", 10, &older), ("s2", 20, &newer), ("s3", 30, &missing)]
        {
            archive
                .insert_message(
                    &sticker(
                        "a@s.whatsapp.net",
                        id,
                        timestamp,
                        Some(path.to_str().expect("utf-8")),
                    ),
                    Some(b"raw"),
                )
                .expect("inserted");
        }
        let recent = archive.recent_stickers(2).expect("lists");
        std::fs::remove_file(&older).ok();
        std::fs::remove_file(&newer).ok();
        assert_eq!(
            recent
                .iter()
                .map(|sticker| &sticker.path)
                .collect::<Vec<_>>(),
            vec![&newer, &older]
        );
    }
}

#[cfg(test)]
mod media_path_tests {
    use super::*;
    use crate::model::{Content, Delivery, Media, MediaState};

    fn picture(id: &str) -> Message {
        Message {
            id: id.into(),
            chat: "a@s.whatsapp.net".into(),
            sender: "a@s.whatsapp.net".into(),
            sender_name: None,
            from_me: false,
            timestamp: 1,
            content: Content::Image {
                media: Media {
                    mime: "image/jpeg".into(),
                    size: 10,
                    width: None,
                    height: None,
                    path: None,
                    state: MediaState::Idle,
                    view_once: false,
                },
                caption: None,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    #[test]
    fn attachment_paths_can_be_listed_moved_and_forgotten() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        archive
            .insert_message(&picture("p1"), None)
            .expect("inserted");
        assert!(archive.media_paths().expect("lists").is_empty());
        archive
            .set_media_path("a@s.whatsapp.net", "p1", Path::new("/old/media/p1.jpg"))
            .expect("filed");
        let listed = archive.media_paths().expect("lists");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].2, Path::new("/old/media/p1.jpg"));
        archive
            .clear_media_path("a@s.whatsapp.net", "p1")
            .expect("cleared");
        assert!(archive.media_paths().expect("lists").is_empty());
    }

    fn filed(archive: &Archive, message: Message, raw: Option<&[u8]>) -> String {
        let id = message.id.clone();
        archive.insert_message(&message, raw).expect("inserted");
        archive
            .set_media_path("a@s.whatsapp.net", &id, Path::new("/synthetic/file"))
            .expect("filed");
        id
    }

    #[test]
    fn only_files_that_can_be_fetched_again_may_expire() {
        let archive = Archive::in_memory().expect("opens");
        archive.ensure_chat("a@s.whatsapp.net", "A").expect("chat");
        let fetchable = filed(&archive, picture("fetchable"), Some(b"raw"));
        filed(&archive, picture("without-keys"), None);

        let mut sticker = picture("sticker");
        let Content::Image { media, .. } = picture("sticker").content else {
            unreachable!()
        };
        sticker.content = Content::Sticker {
            media,
            animated: false,
            audio: None,
        };
        filed(&archive, sticker, Some(b"raw"));

        for (id, status) in [("pending", Delivery::Pending), ("failed", Delivery::Failed)] {
            let mut sent = picture(id);
            sent.from_me = true;
            sent.status = status;
            archive
                .insert_message(&sent, Some(b"raw"))
                .expect("inserted");
            archive
                .set_media_path("a@s.whatsapp.net", id, Path::new("/synthetic/file"))
                .expect("filed");
        }

        let listed = archive.expirable_media().expect("lists");
        assert_eq!(
            listed.iter().map(|row| row.1.as_str()).collect::<Vec<_>>(),
            [fetchable.as_str()]
        );
    }
}
