//! Toolkit-neutral chat-list search, filtering, and stable selection.

use crate::model::{Chat, ChatId};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

/// How archived chats participate in a projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArchiveFilter {
    /// Show only chats that are not archived.
    #[default]
    Exclude,
    /// Show archived chats only.
    Only,
}

/// How muted chats participate in a projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MutedFilter {
    /// Do not filter by mute state.
    #[default]
    All,
    /// Show muted chats only.
    Only,
}

/// Chat kinds included in the sidebar projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChatKindFilter {
    /// Show private chats and groups.
    #[default]
    All,
    /// Show private chats only.
    Private,
    /// Show groups only.
    Groups,
}

impl ChatKindFilter {
    /// Applies chat-kind selection to projection filters.
    pub fn apply(self, filters: &mut ChatListFilters) {
        filters.private_only = matches!(self, Self::Private);
        filters.groups_only = matches!(self, Self::Groups);
    }
}

/// Optional predicates applied to the chat snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChatListFilters {
    pub unread_only: bool,
    pub pinned_only: bool,
    pub private_only: bool,
    pub groups_only: bool,
    pub archive: ArchiveFilter,
    pub muted: MutedFilter,
}

/// Search and filter projection over an ordered chat snapshot.
///
/// Selection is stored by chat ID, not list position, so snapshot reorderings
/// and updates do not change which chat is selected. A removed chat clears
/// selection; filtering a selected chat out of view does not.
#[derive(Clone, Debug, Default)]
pub struct ChatListProjection {
    chats: Vec<Rc<Chat>>,
    query: String,
    filters: ChatListFilters,
    list_members: Option<Arc<HashSet<ChatId>>>,
    selected_id: Option<ChatId>,
}

impl ChatListProjection {
    /// Replaces current snapshot, retaining selection when its ID still exists.
    /// Duplicate IDs in the input collapse in place.
    pub fn replace_snapshot(&mut self, chats: impl IntoIterator<Item = Chat>) {
        self.replace_shared_snapshot(chats.into_iter().map(Rc::new));
    }

    /// Replaces the snapshot using chats shared with the caller. Channels
    /// belong to Updates and are never selectable in the chat list.
    pub fn replace_shared_snapshot(&mut self, chats: impl IntoIterator<Item = Rc<Chat>>) {
        self.chats.clear();
        let chats = chats.into_iter();
        // Scanning the growing list per chat would make a 10k snapshot
        // replacement quadratic.
        let mut positions: std::collections::HashMap<ChatId, usize> =
            std::collections::HashMap::with_capacity(chats.size_hint().0);
        for chat in chats {
            if chat.is_channel() {
                continue;
            }
            match positions.get(&chat.id) {
                Some(&index) => self.chats[index] = chat,
                None => {
                    positions.insert(chat.id.clone(), self.chats.len());
                    self.chats.push(chat);
                }
            }
        }
        // Pinned chats lead, most recently pinned first; the rest keep the
        // snapshot's activity order.
        self.chats
            .sort_by_key(|chat| std::cmp::Reverse((chat.pinned, chat.pinned_at)));
        self.clear_selection_if_missing();
    }

    /// Sets free-text query. Matching is case-insensitive and all query words
    /// must occur in either the chat name or latest-message summary.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_filters(&mut self, filters: ChatListFilters) {
        self.filters = filters;
    }

    pub fn set_list_members(&mut self, members: Option<Arc<HashSet<ChatId>>>) {
        self.list_members = members;
    }

    pub fn has_list_filter(&self) -> bool {
        self.list_members.is_some()
    }

    pub fn list_filter_is_empty(&self) -> bool {
        self.list_members
            .as_ref()
            .is_some_and(|members| members.is_empty())
    }

    /// Iterates visible chats in snapshot order. Locked chats and channels are
    /// always excluded from this normal chat-list projection.
    pub fn visible(&self) -> impl Iterator<Item = &Chat> {
        let terms: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let now = crate::util::now();
        self.chats.iter().map(Rc::as_ref).filter(move |chat| {
            !chat.locked
                && self
                    .list_members
                    .as_ref()
                    .is_none_or(|members| members.contains(&chat.id))
                && terms_match(chat, &terms)
                && (!self.filters.unread_only || chat.is_unread())
                && (!self.filters.pinned_only || chat.pinned)
                && (!self.filters.private_only || chat.kind == crate::model::ChatKind::Direct)
                && (!self.filters.groups_only || chat.kind == crate::model::ChatKind::Group)
                && match self.filters.archive {
                    ArchiveFilter::Exclude => !chat.archived,
                    ArchiveFilter::Only => chat.archived,
                }
                && match self.filters.muted {
                    MutedFilter::All => true,
                    MutedFilter::Only => chat.muted(now),
                }
        })
    }

    /// Selects a chat by ID if it exists in the snapshot, whether currently
    /// filtered out or visible.
    pub fn select(&mut self, id: impl Into<ChatId>) -> bool {
        let id = id.into();
        if self.selected_id.as_ref() == Some(&id) {
            return true;
        }
        if self.chats.iter().any(|chat| chat.id == id) {
            self.selected_id = Some(id);
            true
        } else {
            false
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected_id = None;
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.selected_id.as_deref()
    }

    #[cfg(test)]
    pub fn selected_chat(&self) -> Option<&Chat> {
        let id = self.selected_id.as_deref()?;
        self.chats.iter().find(|chat| chat.id == id).map(Rc::as_ref)
    }

    fn clear_selection_if_missing(&mut self) {
        if self
            .selected_id
            .as_ref()
            .is_some_and(|selected| !self.chats.iter().any(|chat| &chat.id == selected))
        {
            self.selected_id = None;
        }
    }
}

fn terms_match(chat: &Chat, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    // Bound the sliding scan for long names and preserve Unicode lowercasing.
    let lowercase_name =
        (chat.name.len() > 64 || !chat.name.is_ascii()).then(|| chat.name.to_lowercase());
    let mut summary = None;
    terms.iter().all(|term| {
        let in_name = match &lowercase_name {
            Some(name) => name.contains(term),
            None => chat
                .name
                .as_bytes()
                .windows(term.len())
                .any(|part| part.eq_ignore_ascii_case(term.as_bytes())),
        };
        in_name
            || chat.last.as_ref().is_some_and(|message| {
                summary
                    .get_or_insert_with(|| message.summary.to_lowercase())
                    .contains(term)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LastMessage;

    fn chat(id: &str, name: &str) -> Chat {
        Chat::new(id.into(), name.into())
    }

    fn projection(chats: impl IntoIterator<Item = Chat>) -> ChatListProjection {
        let mut projection = ChatListProjection::default();
        projection.replace_snapshot(chats);
        projection
    }

    fn ids(projection: &ChatListProjection) -> Vec<&str> {
        projection.visible().map(|chat| chat.id.as_str()).collect()
    }

    #[test]
    fn unread_filter_includes_reminders_without_a_message_count() {
        let mut marked = chat("one", "One");
        marked.marked_unread = true;
        let mut projection = projection([marked, chat("two", "Two")]);
        projection.set_filters(ChatListFilters {
            unread_only: true,
            ..Default::default()
        });
        assert_eq!(ids(&projection), ["one"]);
    }

    #[test]
    fn custom_list_membership_intersects_existing_filters() {
        let mut unread = chat("one@s.whatsapp.net", "One");
        unread.unread = 1;
        let mut archived = chat("two@s.whatsapp.net", "Two");
        archived.unread = 1;
        archived.archived = true;
        let mut projection = projection([unread, archived, chat("three@s.whatsapp.net", "Three")]);
        projection.set_filters(ChatListFilters {
            unread_only: true,
            ..Default::default()
        });
        projection.set_list_members(Some(Arc::new(
            [
                "one@s.whatsapp.net",
                "two@s.whatsapp.net",
                "three@s.whatsapp.net",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        )));
        assert_eq!(ids(&projection), ["one@s.whatsapp.net"]);
        projection.set_list_members(Some(Default::default()));
        assert!(ids(&projection).is_empty());
        projection.set_list_members(None);
        assert_eq!(ids(&projection), ["one@s.whatsapp.net"]);
    }

    #[test]
    fn searches_names_and_latest_message_summaries() {
        let mut ada = chat("ada@s.whatsapp.net", "Ada Lovelace");
        ada.last = Some(LastMessage {
            from_me: false,
            sender: "ada@s.whatsapp.net".into(),
            sender_name: None,
            summary: "Analytical engine notes".into(),
            status: Default::default(),
        });
        let mut projection = projection([ada, chat("bob@s.whatsapp.net", "Bob")]);

        projection.set_query("LOVELACE");
        assert_eq!(ids(&projection), ["ada@s.whatsapp.net"]);
        projection.set_query("engine notes");
        assert_eq!(ids(&projection), ["ada@s.whatsapp.net"]);
        projection.set_query("ada engine");
        assert_eq!(ids(&projection), ["ada@s.whatsapp.net"]);
        projection.set_query("missing");
        assert!(ids(&projection).is_empty());
    }

    #[test]
    fn archived_search_combines_name_substrings_and_unicode_message_terms() {
        let mut chat = chat("one", "Ana Martins");
        chat.archived = true;
        chat.last = Some(LastMessage {
            from_me: false,
            sender: "one".into(),
            sender_name: None,
            summary: "Reunião ÀS oito".into(),
            status: Default::default(),
        });
        let mut projection = projection([chat.clone()]);
        projection.set_filters(ChatListFilters {
            archive: ArchiveFilter::Only,
            ..Default::default()
        });
        projection.set_query("  ARti  reunião às ");
        assert_eq!(ids(&projection), ["one"]);
        chat.name = "Ana Mártins".into();
        projection.replace_snapshot([chat]);
        assert!(ids(&projection).is_empty());
        projection.set_query("MÁRTI OITO");
        assert_eq!(ids(&projection), ["one"]);
    }

    #[test]
    fn pinned_chats_lead_in_pin_order_and_the_rest_keep_activity_order() {
        let mut old_pin = chat("old-pin", "Old pin");
        old_pin.pinned = true;
        old_pin.pinned_at = 100;
        let mut new_pin = chat("new-pin", "New pin");
        new_pin.pinned = true;
        new_pin.pinned_at = 200;
        let projection = projection([
            chat("recent", "Recent"),
            old_pin,
            chat("older", "Older"),
            new_pin,
        ]);
        assert_eq!(ids(&projection), ["new-pin", "old-pin", "recent", "older"]);
    }

    #[test]
    fn applies_unread_pinned_archive_and_muted_filters() {
        let now = crate::util::now();
        let mut unread_pinned = chat("one", "One");
        unread_pinned.unread = 2;
        unread_pinned.pinned = true;
        unread_pinned.muted_until = Some(now + 3600);
        let mut archived = chat("two", "Two");
        archived.archived = true;
        let mut expired = chat("three", "Three");
        expired.muted_until = Some(now - 3600);
        let mut projection = projection([unread_pinned, archived, expired]);

        projection.set_filters(ChatListFilters {
            unread_only: true,
            pinned_only: true,
            ..Default::default()
        });
        assert_eq!(ids(&projection), ["one"]);
        projection.set_filters(ChatListFilters {
            archive: ArchiveFilter::Only,
            ..Default::default()
        });
        assert_eq!(ids(&projection), ["two"]);
        projection.set_filters(ChatListFilters {
            muted: MutedFilter::Only,
            ..Default::default()
        });
        assert_eq!(ids(&projection), ["one"]);
    }

    #[test]
    fn filters_private_chats_and_groups_independently() {
        let mut projection = projection([
            chat("one@s.whatsapp.net", "Private"),
            chat("123@g.us", "Group"),
        ]);
        projection.set_filters(ChatListFilters {
            private_only: true,
            ..Default::default()
        });
        assert_eq!(ids(&projection), ["one@s.whatsapp.net"]);
        projection.set_filters(ChatListFilters {
            groups_only: true,
            ..Default::default()
        });
        assert_eq!(ids(&projection), ["123@g.us"]);
    }

    #[test]
    fn chat_kind_filter_maps_to_projection_flags() {
        let cases = [
            (ChatKindFilter::All, false, false),
            (ChatKindFilter::Private, true, false),
            (ChatKindFilter::Groups, false, true),
        ];
        for (kind, private_only, groups_only) in cases {
            let mut filters = ChatListFilters {
                private_only: true,
                groups_only: true,
                ..Default::default()
            };
            kind.apply(&mut filters);
            assert_eq!(filters.private_only, private_only);
            assert_eq!(filters.groups_only, groups_only);
        }
    }

    #[test]
    fn clearing_the_selection_keeps_the_chats() {
        let mut projection = projection([chat("one", "One"), chat("two", "Two")]);
        assert!(projection.select("two"));
        projection.clear_selection();
        assert_eq!(projection.selected_id(), None);
        assert_eq!(ids(&projection), ["one", "two"]);
    }

    #[test]
    fn locked_chats_stay_hidden_and_selection_tracks_id_across_updates() {
        let mut locked = chat("secret", "Secret");
        locked.locked = true;
        let one = chat("one", "One");
        let two = chat("two", "Two");
        let mut projection = projection([one.clone(), locked, two.clone()]);
        assert_eq!(ids(&projection), ["one", "two"]);
        assert!(projection.select("two"));

        let mut updated_two = two;
        updated_two.name = "Updated Two".into();
        projection.replace_snapshot([updated_two, one.clone()]);
        assert_eq!(projection.selected_id(), Some("two"));
        assert_eq!(projection.selected_chat().unwrap().name, "Updated Two");

        projection.set_query("no match");
        assert!(projection.select("two"));
        assert_eq!(projection.selected_id(), Some("two"));
        projection.replace_snapshot([one]);
        assert!(!projection.select("two"));
        assert_eq!(projection.selected_id(), None);
    }

    #[test]
    fn replaces_10k_chat_snapshots_quickly_and_in_order() {
        use std::time::{Duration, Instant};

        let participants: std::sync::Arc<[String]> = (0..200)
            .map(|index| format!("member-{index}@s.whatsapp.net"))
            .collect::<Vec<_>>()
            .into();
        let fixture: Vec<Chat> = (0..10_000)
            .map(|index| {
                let mut chat = chat(&format!("{index}@s.whatsapp.net"), &format!("Chat {index}"));
                chat.participants = participants.clone();
                chat
            })
            .collect();
        let selected = fixture[5_000].id.clone();
        let mut projection = projection(fixture.iter().cloned());
        assert!(projection.select(selected.clone()));

        let start = Instant::now();
        let copied: Vec<Vec<String>> = (0..10_000).map(|_| participants.to_vec()).collect();
        let copied_time = start.elapsed();
        let start = Instant::now();
        let shared: Vec<_> = (0..10_000).map(|_| participants.clone()).collect();
        let shared_time = start.elapsed();
        assert_eq!(copied[5_000].as_slice(), shared[5_000].as_ref());
        eprintln!("10k participant copies: {copied_time:?}, shared: {shared_time:?}");
        drop((copied, shared));

        let mut reversed = fixture;
        reversed.reverse();
        let start = Instant::now();
        projection.replace_snapshot(reversed.iter().cloned());
        eprintln!(
            "10k snapshot replacement with 200 shared participants: {:?}",
            start.elapsed()
        );
        assert!(start.elapsed() < Duration::from_millis(500));
        assert_eq!(projection.selected_id(), Some(selected.as_str()));
        assert_eq!(
            projection.selected_chat(),
            reversed.iter().find(|chat| chat.id == selected)
        );
        assert!(std::sync::Arc::ptr_eq(
            &projection.selected_chat().unwrap().participants,
            &participants
        ));
        assert!(
            ids(&projection)
                .iter()
                .eq(reversed.iter().map(|chat| &chat.id))
        );

        let shared_snapshot: Vec<_> = reversed.iter().cloned().map(Rc::new).collect();
        let start = Instant::now();
        projection.replace_shared_snapshot(shared_snapshot.iter().cloned());
        eprintln!("10k shared snapshot replacement: {:?}", start.elapsed());
        assert_eq!(projection.selected_id(), Some(selected.as_str()));
        assert_eq!(
            projection.selected_chat(),
            Some(shared_snapshot[4_999].as_ref())
        );
        assert!(std::ptr::eq(
            projection.selected_chat().unwrap(),
            shared_snapshot[4_999].as_ref()
        ));
        assert!(
            ids(&projection)
                .iter()
                .eq(reversed.iter().map(|chat| &chat.id))
        );

        projection.set_query("chat 777");
        assert_eq!(ids(&projection).len(), 19);
    }

    #[test]
    fn shared_snapshot_keeps_duplicate_selection_and_lock_semantics() {
        let original = Rc::new(chat("one", "Original"));
        let replacement = Rc::new(chat("one", "Replacement"));
        let mut hidden = chat("hidden", "Hidden");
        hidden.locked = true;
        let hidden = Rc::new(hidden);
        let mut projection = ChatListProjection::default();
        projection.replace_shared_snapshot([original, hidden.clone(), replacement.clone()]);
        assert_eq!(ids(&projection), ["one"]);
        assert!(projection.select("hidden"));
        assert!(std::ptr::eq(
            projection.selected_chat().unwrap(),
            hidden.as_ref()
        ));
        projection.replace_shared_snapshot([replacement.clone(), hidden]);
        assert_eq!(projection.selected_id(), Some("hidden"));
        projection.replace_shared_snapshot([replacement.clone()]);
        assert_eq!(projection.selected_id(), None);
        assert!(std::ptr::eq(
            projection.visible().next().unwrap(),
            replacement.as_ref()
        ));
    }

    #[test]
    fn channels_stay_out_of_chat_and_archive_projections() {
        let mut archived_channel = chat("99@newsletter", "Archived Channel");
        archived_channel.archived = true;
        let mut projection = projection([
            chat("one@s.whatsapp.net", "One"),
            chat("42@newsletter", "News Channel"),
            archived_channel,
        ]);
        assert_eq!(ids(&projection), ["one@s.whatsapp.net"]);
        assert!(projection.select("one@s.whatsapp.net"));
        assert!(!projection.select("42@newsletter"));
        assert_eq!(projection.selected_id(), Some("one@s.whatsapp.net"));

        projection.set_filters(ChatListFilters {
            archive: ArchiveFilter::Only,
            ..Default::default()
        });
        assert!(ids(&projection).is_empty());
        assert!(!projection.select("99@newsletter"));
    }
}
