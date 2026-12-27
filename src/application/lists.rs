use super::NativeApplication;
use crate::i18n::gettext;
use crate::model::{CustomChatList, ListChangeKind, ListChangeOutcome};
use libadwaita as adw;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ListMenuAvailability {
    NotApplicable,
    Ready,
    Updating,
    Unavailable,
    Offline,
}

pub(super) fn list_menu_availability(
    chat: &str,
    connected: bool,
    has_catalog: bool,
    updating: bool,
) -> ListMenuAvailability {
    if !can_join_list(chat) {
        ListMenuAvailability::NotApplicable
    } else if !connected {
        ListMenuAvailability::Offline
    } else if has_catalog {
        ListMenuAvailability::Ready
    } else if updating {
        ListMenuAvailability::Updating
    } else {
        ListMenuAvailability::Unavailable
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ListChoiceState {
    Available,
    Pending,
    Member,
    /// A member whose removal was sent and is not committed yet.
    Removing,
    Deleting {
        member: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ListChoice {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) slot: Option<u8>,
    pub(super) state: ListChoiceState,
}

/// Individual and group chats can join a list; channels and broadcasts cannot.
pub(super) fn can_join_list(chat: &str) -> bool {
    use whatsapp_rust::wacore_binary::jid::{Jid, JidExt};
    chat.parse::<Jid>().is_ok_and(|jid| {
        jid.to_non_ad_string() == chat && (jid.is_group() || jid.is_pn() || jid.is_lid())
    })
}

/// The lists `chat` can be added to or already shows in, in the order the
/// sidebar offers them: by name, unnamed first, then by id.
pub(super) fn list_choices(lists: &[CustomChatList], chat: &str) -> Vec<ListChoice> {
    lists
        .iter()
        .filter(|list| list.editable)
        .map(|list| ListChoice {
            id: list.id.clone(),
            label: super::sidebar::list_display_name(list.name.as_deref()),
            slot: crate::model::list_color::list_color_slot(list.color),
            state: if list.pending_delete {
                ListChoiceState::Deleting {
                    member: list.members.contains(chat),
                }
            } else if list.members.contains(chat) && list.pending_removal.contains(chat) {
                ListChoiceState::Removing
            } else if list.members.contains(chat) {
                ListChoiceState::Member
            } else if list.pending.contains(chat) {
                ListChoiceState::Pending
            } else {
                ListChoiceState::Available
            },
        })
        .collect()
}

fn change_toast(
    kind: ListChangeKind,
    outcome: ListChangeOutcome,
    chat: Option<&str>,
    list: Option<&str>,
) -> String {
    let chat = chat
        .filter(|name| !name.trim().is_empty())
        .map_or_else(|| gettext("Unknown chat"), str::to_owned);
    let list = super::sidebar::list_display_name(list);
    let template = match (kind, outcome) {
        (ListChangeKind::AddChat, ListChangeOutcome::Confirmed) => {
            gettext("Added “{chat}” to “{list}”")
        }
        (
            ListChangeKind::AddChat,
            ListChangeOutcome::Rejected
            | ListChangeOutcome::NameTaken
            | ListChangeOutcome::Conflict,
        ) => gettext("Could not add “{chat}” to “{list}”"),
        (ListChangeKind::AddChat, ListChangeOutcome::Unavailable) => {
            gettext("Could not add “{chat}”: “{list}” is unavailable")
        }
        (ListChangeKind::RemoveChat, ListChangeOutcome::Confirmed) => {
            gettext("Removed “{chat}” from “{list}”")
        }
        (
            ListChangeKind::RemoveChat,
            ListChangeOutcome::Rejected
            | ListChangeOutcome::NameTaken
            | ListChangeOutcome::Conflict,
        ) => gettext("Could not remove “{chat}” from “{list}”"),
        (ListChangeKind::RemoveChat, ListChangeOutcome::Unavailable) => {
            gettext("Could not remove “{chat}”: “{list}” is unavailable")
        }
    };
    template
        .split("{chat}")
        .map(|part| part.replace("{list}", &list))
        .collect::<Vec<_>>()
        .join(&chat)
}

impl NativeApplication {
    pub(super) fn show_list_change_toast(
        &mut self,
        kind: ListChangeKind,
        chat: &str,
        list_name: Option<&str>,
        outcome: ListChangeOutcome,
    ) {
        let chat = self
            .chat_snapshots
            .iter()
            .find(|known| known.id == chat)
            .map(|known| known.name.as_str());
        self.present_list_change_toast(change_toast(kind, outcome, chat, list_name));
    }

    pub(super) fn present_list_change_toast(&mut self, title: String) {
        let toast = adw::Toast::builder().title(title).use_markup(false).build();
        self.present_list_toast(toast);
    }

    pub(super) fn present_list_toast(&mut self, toast: adw::Toast) {
        self.dismiss_list_change_toast();
        self.add_toast(toast.clone());
        self.list_change_toast = Some(toast);
    }

    pub(super) fn dismiss_list_change_toast(&mut self) {
        if let Some(toast) = self.list_change_toast.take() {
            // The old title must not remain visible during the dismissal animation.
            toast.set_title("");
            toast.dismiss();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashSet, sync::Arc};

    const CHAT: &str = "15550000002@s.whatsapp.net";

    #[test]
    fn menu_availability_distinguishes_eligibility_catalog_and_recovery() {
        use ListMenuAvailability::*;
        for connected in [false, true] {
            for catalog in [false, true] {
                for updating in [false, true] {
                    assert_eq!(
                        list_menu_availability("status@broadcast", connected, catalog, updating),
                        NotApplicable
                    );
                    let expected = if !connected {
                        Offline
                    } else if catalog {
                        Ready
                    } else if updating {
                        Updating
                    } else {
                        Unavailable
                    };
                    assert_eq!(
                        list_menu_availability(CHAT, connected, catalog, updating),
                        expected
                    );
                }
            }
        }
    }

    fn list(
        id: &str,
        name: Option<&str>,
        editable: bool,
        members: &[&str],
        pending: &[&str],
    ) -> CustomChatList {
        list_with_removals(id, name, editable, members, pending, &[])
    }

    fn list_with_removals(
        id: &str,
        name: Option<&str>,
        editable: bool,
        members: &[&str],
        pending: &[&str],
        removing: &[&str],
    ) -> CustomChatList {
        CustomChatList {
            id: id.into(),
            name: name.map(str::to_owned),
            members: Arc::new(
                members
                    .iter()
                    .map(|id| (*id).to_owned())
                    .collect::<HashSet<_>>(),
            ),
            editable,
            pending: Arc::new(
                pending
                    .iter()
                    .map(|id| (*id).to_owned())
                    .collect::<HashSet<_>>(),
            ),
            pending_removal: Arc::new(
                removing
                    .iter()
                    .map(|id| (*id).to_owned())
                    .collect::<HashSet<_>>(),
            ),
            pending_delete: false,
            pending_rename: None,
            pending_creation_add: false,
            ..Default::default()
        }
    }

    #[test]
    fn only_individual_and_group_chats_can_join_a_list() {
        for chat in [CHAT, "101@lid", "120363000000000001@g.us"] {
            assert!(can_join_list(chat), "{chat}");
        }
        for chat in [
            "120363000000000002@newsletter",
            "status@broadcast",
            "1555@s.whatsapp.net:7",
            "not a jid",
            "",
        ] {
            assert!(!can_join_list(chat), "{chat}");
        }
    }

    #[test]
    fn choices_hide_lists_the_phone_does_not_let_the_person_change() {
        let lists = [
            list("kept", Some("Kept"), true, &[], &[]),
            list("locked", Some("Locked"), false, &[], &[]),
        ];
        let choices = list_choices(&lists, CHAT);
        assert_eq!(
            choices,
            [ListChoice {
                id: "kept".into(),
                label: "Kept".into(),
                slot: None,
                state: ListChoiceState::Available
            }]
        );
    }

    #[test]
    fn choices_show_members_and_pending_requests_of_this_chat_only() {
        let lists = [
            list("member", Some("A"), true, &[CHAT], &[]),
            list("pending", Some("B"), true, &[], &[CHAT]),
            list(
                "other",
                Some("C"),
                true,
                &["someone@s.whatsapp.net"],
                &["else@s.whatsapp.net"],
            ),
        ];
        let states: Vec<_> = list_choices(&lists, CHAT)
            .into_iter()
            .map(|choice| (choice.id, choice.state))
            .collect();
        assert_eq!(
            states,
            [
                ("member".to_owned(), ListChoiceState::Member),
                ("pending".to_owned(), ListChoiceState::Pending),
                ("other".to_owned(), ListChoiceState::Available),
            ]
        );
    }

    #[test]
    fn a_pending_removal_marks_only_the_member_it_names() {
        let lists = [
            list_with_removals("busy", Some("A"), true, &[CHAT], &[], &[CHAT]),
            list_with_removals(
                "other",
                Some("B"),
                true,
                &[CHAT],
                &[],
                &["someone@s.whatsapp.net"],
            ),
        ];
        let states: Vec<_> = list_choices(&lists, CHAT)
            .into_iter()
            .map(|choice| (choice.id, choice.state))
            .collect();
        assert_eq!(
            states,
            [
                ("busy".to_owned(), ListChoiceState::Removing),
                ("other".to_owned(), ListChoiceState::Member),
            ]
        );
    }

    #[test]
    fn choices_follow_the_order_of_the_sidebar_and_name_unnamed_lists() {
        let lists = [
            list("b", Some("Sunday"), true, &[], &[]),
            list("z", None, true, &[], &[]),
            list("a", Some("Sunday"), true, &[], &[]),
            list("c", Some("Saturday"), true, &[], &[]),
        ];
        let order: Vec<_> = list_choices(&lists, CHAT)
            .into_iter()
            .map(|choice| (choice.id, choice.label))
            .collect();
        assert_eq!(
            order,
            [
                ("b".to_owned(), "Sunday".to_owned()),
                ("z".to_owned(), "Unnamed list".to_owned()),
                ("a".to_owned(), "Sunday".to_owned()),
                ("c".to_owned(), "Saturday".to_owned()),
            ]
        );
    }

    #[test]
    fn only_a_confirmed_request_is_reported_as_added() {
        let chat = Some("Synthetic Person");
        let list = Some("Saturday");
        assert_eq!(
            change_toast(
                ListChangeKind::AddChat,
                ListChangeOutcome::Confirmed,
                chat,
                list
            ),
            "Added “Synthetic Person” to “Saturday”"
        );
        assert_eq!(
            change_toast(
                ListChangeKind::AddChat,
                ListChangeOutcome::Rejected,
                chat,
                list
            ),
            "Could not add “Synthetic Person” to “Saturday”"
        );
        assert_eq!(
            change_toast(
                ListChangeKind::AddChat,
                ListChangeOutcome::Unavailable,
                chat,
                list
            ),
            "Could not add “Synthetic Person”: “Saturday” is unavailable"
        );
        assert_eq!(
            change_toast(
                ListChangeKind::AddChat,
                ListChangeOutcome::Confirmed,
                None,
                None
            ),
            "Added “Unknown chat” to “Unnamed list”"
        );
    }

    #[test]
    fn only_a_confirmed_request_is_reported_as_removed() {
        let chat = Some("Synthetic Person");
        let list = Some("Saturday");
        let kind = ListChangeKind::RemoveChat;
        assert_eq!(
            change_toast(kind, ListChangeOutcome::Confirmed, chat, list),
            "Removed “Synthetic Person” from “Saturday”"
        );
        assert_eq!(
            change_toast(kind, ListChangeOutcome::Rejected, chat, list),
            "Could not remove “Synthetic Person” from “Saturday”"
        );
        assert_eq!(
            change_toast(kind, ListChangeOutcome::Unavailable, chat, list),
            "Could not remove “Synthetic Person”: “Saturday” is unavailable"
        );
    }

    #[test]
    fn toast_keeps_placeholder_like_names_literal() {
        assert_eq!(
            change_toast(
                ListChangeKind::AddChat,
                ListChangeOutcome::Confirmed,
                Some("{list}"),
                Some("{chat}")
            ),
            "Added “{list}” to “{chat}”"
        );
    }
}
