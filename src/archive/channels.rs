//! Persistence for WhatsApp channels (`@newsletter`): metadata, monotonic
//! server message IDs, aggregated reaction counts and server-counted polls.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, params};

use super::{Archive, Result, kind_name};
use crate::model::{ChannelInfo, ChatKind, Content, Message, Reaction};

pub(super) const SCHEMA: &str = "
CREATE INDEX IF NOT EXISTS messages_by_server_id
    ON messages (chat, server_id)
    WHERE server_id IS NOT NULL;
";

impl Archive {
    /// Creates or updates a subscribed channel's row and metadata.
    pub fn upsert_channel_info(
        &self,
        id: &str,
        name: &str,
        info: &ChannelInfo,
        muted: Option<bool>,
    ) -> Result<()> {
        let fallback = id.split('@').next().unwrap_or(id);
        let clean_name = name.trim();
        let insert_name = if clean_name.is_empty() {
            fallback
        } else {
            clean_name
        };
        let update_name = (!clean_name.is_empty()).then_some(clean_name);
        let meta = serde_json::to_string(info).unwrap_or_default();
        let admin = info.role.can_post();
        let read_only = !admin;
        let muted_until = muted.map(|is_muted| if is_muted { Some(0_i64) } else { None });

        self.connection.execute(
            "INSERT INTO chats (id, name, kind, read_only, admin, muted_until, channel_meta)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                name = COALESCE(?8, name),
                read_only = ?4,
                admin = ?5,
                muted_until = CASE WHEN ?9 THEN ?6 ELSE muted_until END,
                channel_meta = ?7",
            params![
                id,
                insert_name,
                kind_name(ChatKind::Broadcast),
                read_only,
                admin,
                muted_until.flatten(),
                meta,
                update_name,
                muted.is_some(),
            ],
        )?;
        Ok(())
    }

    /// Updates metadata for a channel only when a row already exists in the archive.
    pub fn update_existing_channel_info(
        &self,
        id: &str,
        name: Option<&str>,
        info: &ChannelInfo,
        muted: Option<bool>,
    ) -> Result<bool> {
        let update_name = name.map(str::trim).filter(|text| !text.is_empty());
        let meta = serde_json::to_string(info).unwrap_or_default();
        let admin = info.role.can_post();
        let read_only = !admin;
        let muted_until = muted.map(|is_muted| if is_muted { Some(0_i64) } else { None });
        let changed = self.connection.execute(
            "UPDATE chats SET
                name = COALESCE(?2, name),
                read_only = ?3,
                admin = ?4,
                muted_until = CASE WHEN ?5 THEN ?6 ELSE muted_until END,
                channel_meta = ?7
             WHERE id = ?1",
            params![
                id,
                update_name,
                read_only,
                admin,
                muted.is_some(),
                muted_until.flatten(),
                meta,
            ],
        )?;
        Ok(changed > 0)
    }

    /// Removes previously followed channels absent from a fresh `list_subscribed`
    /// snapshot, keeping `keep_id` if the user currently has it open in preview.
    pub fn prune_unfollowed_channels(
        &self,
        subscribed: &HashSet<String>,
        keep_id: Option<&str>,
    ) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT id, channel_meta FROM chats
             WHERE id LIKE '%@newsletter' AND channel_meta IS NOT NULL",
        )?;
        let candidates: Vec<(String, String)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_>>()?;
        drop(statement);

        let mut removed = Vec::new();
        for (id, raw_meta) in candidates {
            if subscribed.contains(&id) {
                continue;
            }
            let Ok(mut meta) = serde_json::from_str::<ChannelInfo>(&raw_meta) else {
                continue;
            };
            if !meta.role.is_following() {
                continue;
            }
            if keep_id == Some(id.as_str()) {
                meta.role = crate::model::ChannelRole::Guest;
                self.update_existing_channel_info(&id, None, &meta, None)?;
                continue;
            }
            if self.delete_chat(&id, i64::MAX)? {
                removed.push(id);
            }
        }
        Ok(removed)
    }

    /// Associates a channel message with its server-assigned monotonic ID.
    pub fn set_message_server_id(&self, chat: &str, id: &str, server_id: u64) -> Result<()> {
        let Ok(value) = i64::try_from(server_id) else {
            return Ok(());
        };
        self.connection.execute(
            "UPDATE messages SET server_id = ?3 WHERE chat = ?1 AND id = ?2",
            params![chat, id, value],
        )?;
        Ok(())
    }

    pub fn message_server_id(&self, chat: &str, id: &str) -> Result<Option<u64>> {
        let stored: Option<Option<i64>> = self
            .connection
            .query_row(
                "SELECT server_id FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(stored.flatten().and_then(|id| u64::try_from(id).ok()))
    }

    pub fn message_id_by_server_id(&self, chat: &str, server_id: u64) -> Result<Option<String>> {
        let Ok(value) = i64::try_from(server_id) else {
            return Ok(None);
        };
        self.connection
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1 AND server_id = ?2 LIMIT 1",
                params![chat, value],
                |row| row.get(0),
            )
            .optional()
    }

    /// Lowest `server_id` archived for `chat`, used as the `before` cursor when
    /// paging older channel posts.
    pub fn oldest_channel_server_id(&self, chat: &str) -> Result<Option<u64>> {
        let oldest: Option<Option<i64>> = self
            .connection
            .query_row(
                "SELECT MIN(server_id) FROM messages WHERE chat = ?1 AND server_id IS NOT NULL",
                params![chat],
                |row| row.get(0),
            )
            .optional()?;
        Ok(oldest.flatten().and_then(|id| u64::try_from(id).ok()))
    }

    /// Merges independently fetched reaction counts and viewer selection.
    /// Missing counters preserve the totals, including the viewer's contribution.
    pub fn set_channel_reaction_counts(
        &self,
        chat: &str,
        id: &str,
        counts: Option<&[(String, u64)]>,
        my_emoji: Option<&str>,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let own = match my_emoji {
            Some(emoji) => (!emoji.is_empty()).then(|| emoji.to_owned()),
            None => message
                .reactions
                .iter()
                .find(|reaction| reaction.from_me && !reaction.emoji.is_empty())
                .map(|reaction| reaction.emoji.clone()),
        };

        let mut updated = match counts {
            Some(counts) => counts
                .iter()
                .filter(|(emoji, count)| !emoji.is_empty() && *count > 0)
                .map(|(emoji, count)| Reaction {
                    sender: String::new(),
                    from_me: false,
                    emoji: emoji.clone(),
                    count: Some(*count),
                })
                .collect(),
            None => message.reactions.clone(),
        };
        for reaction in &mut updated {
            reaction.from_me = own.as_deref() == Some(reaction.emoji.as_str());
        }
        if let Some(own_emoji) = own
            && !updated.iter().any(|reaction| reaction.emoji == own_emoji)
        {
            updated.push(Reaction {
                sender: String::new(),
                from_me: true,
                emoji: own_emoji,
                count: Some(1),
            });
        }

        if message.reactions == updated {
            return Ok(None);
        }
        message.reactions = updated;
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

    /// Applies our confirmed reaction to a channel post's counts.
    pub fn set_my_channel_reaction(
        &self,
        chat: &str,
        id: &str,
        emoji: &str,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        for reaction in &mut message.reactions {
            if reaction.from_me {
                reaction.from_me = false;
                let next = reaction.count.unwrap_or(1).saturating_sub(1);
                reaction.count = Some(next);
            }
        }
        message
            .reactions
            .retain(|reaction| reaction.count.unwrap_or(1) > 0 && !reaction.emoji.is_empty());

        if !emoji.is_empty() {
            if let Some(existing) = message
                .reactions
                .iter_mut()
                .find(|reaction| reaction.emoji == emoji)
            {
                existing.from_me = true;
                existing.count = Some(existing.count.unwrap_or(1).saturating_add(1));
            } else {
                message.reactions.push(Reaction {
                    sender: String::new(),
                    from_me: true,
                    emoji: emoji.to_owned(),
                    count: Some(1),
                });
            }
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

    /// Updates a channel poll's server-counted tallies and optionally our own vote.
    pub fn set_channel_poll_tallies(
        &self,
        chat: &str,
        id: &str,
        tallies: &[([u8; 32], u64)],
        my_hashes: Option<&[[u8; 32]]>,
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let Content::Poll { options, state, .. } = &mut message.content else {
            return Ok(None);
        };
        let hashes: Vec<[u8; 32]> = options
            .iter()
            .map(|option| whatsapp_rust::wacore::poll::compute_option_hash(option))
            .collect();
        let mut counts = if tallies.is_empty() && my_hashes.is_some() {
            let mut cached = state.counts.clone();
            cached.resize(options.len(), 0);
            cached
        } else {
            vec![0_usize; options.len()]
        };
        for (option_hash, tally) in tallies {
            if let Some(index) = hashes.iter().position(|hash| hash == option_hash) {
                counts[index] = usize::try_from(*tally).unwrap_or(usize::MAX);
            }
        }
        let mut selected = state.selected.clone();
        if let Some(my_hashes) = my_hashes {
            selected.clear();
            for chosen in my_hashes {
                if let Some(index) = hashes.iter().position(|hash| hash == chosen)
                    && !selected.contains(&index)
                {
                    selected.push(index);
                }
            }
            selected.sort_unstable();
        }
        for &index in &selected {
            if let Some(slot) = counts.get_mut(index)
                && *slot == 0
            {
                *slot = 1;
            }
        }
        let voters = counts
            .iter()
            .fold(0_usize, |acc, &count| acc.saturating_add(count));
        if state.counts == counts
            && state.selected == selected
            && state.voters == voters
            && state.history_complete
        {
            return Ok(None);
        }
        state.counts = counts;
        state.selected = selected;
        state.voters = voters;
        state.history_complete = true;
        state.refresh_needed = false;

        self.connection.execute(
            "UPDATE messages SET content = ?3 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(&message.content).unwrap_or_default()
            ],
        )?;
        Ok(Some(message))
    }

    /// Records our newly submitted channel poll selection and adjusts tallies locally.
    pub fn set_my_channel_poll_choices(
        &self,
        chat: &str,
        id: &str,
        choices: &[usize],
    ) -> Result<Option<Message>> {
        let Some(mut message) = self.message(chat, id)? else {
            return Ok(None);
        };
        let Content::Poll { options, state, .. } = &mut message.content else {
            return Ok(None);
        };
        state.counts.resize(options.len(), 0);
        for &previous in &state.selected {
            if !choices.contains(&previous)
                && let Some(slot) = state.counts.get_mut(previous)
            {
                *slot = slot.saturating_sub(1);
            }
        }
        for &next in choices {
            if !state.selected.contains(&next)
                && let Some(slot) = state.counts.get_mut(next)
            {
                *slot = slot.saturating_add(1);
            }
        }
        let mut sorted = choices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        state.selected = sorted;
        state.voters = state
            .counts
            .iter()
            .fold(0_usize, |acc, &count| acc.saturating_add(count));
        state.history_complete = true;
        state.refresh_needed = false;

        self.connection.execute(
            "UPDATE messages SET content = ?3 WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                serde_json::to_string(&message.content).unwrap_or_default()
            ],
        )?;
        Ok(Some(message))
    }
}
