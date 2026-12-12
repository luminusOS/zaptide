use super::*;
use crate::backend::worker::list_allocation;
use crate::model::list_name::{self, ListNameProblem};
use std::collections::BTreeMap;

impl Worker {
    pub(super) fn validate_list_write(
        &self,
        target: &mut ListChangeTarget,
        list: &mut String,
    ) -> Result<Option<ListWrite>, ListChangeOutcome> {
        if let ListChangeTarget::Create { name, color, .. }
        | ListChangeTarget::BatchCreate { name, color, .. } = target
        {
            return self.plan_creation(name, color, list).map(Some);
        }
        let unavailable = ListChangeOutcome::Unavailable;
        let after_creation = matches!(target, ListChangeTarget::Created { .. });
        let batch_chat = matches!(
            target,
            ListChangeTarget::BatchChat { .. } | ListChangeTarget::CorrelatedChat { .. }
        );
        let list = list.as_str();
        let destination = self
            .custom_lists
            .stored
            .as_ref()
            .and_then(|lists| lists.iter().find(|stored| stored.definition.id == list))
            .filter(|stored| stored.editable)
            .ok_or(unavailable)?;
        if let ListChangeTarget::CorrelatedChat {
            definition: Some(expected),
            ..
        } = target
            && !same_definition(expected, &destination.definition)
        {
            return Err(unavailable);
        }
        let pending = || {
            self.custom_lists
                .pending
                .iter()
                .filter(|pending| pending.list == list)
        };
        if pending().any(|pending| matches!(pending.target, ListChangeTarget::Delete { .. })) {
            return if after_creation
                || batch_chat
                || matches!(target, ListChangeTarget::Rename { .. })
            {
                Err(unavailable)
            } else {
                Ok(None)
            };
        }
        let (kind, id) = match target {
            ListChangeTarget::Chat { kind, id }
            | ListChangeTarget::BatchChat { kind, id }
            | ListChangeTarget::CorrelatedChat { kind, id, .. } => (*kind, id),
            ListChangeTarget::Created { id, .. } => (ListChangeKind::AddChat, id),
            ListChangeTarget::Delete { confirmed_name } => {
                if pending().next().is_some()
                    || self.custom_lists.has_creation_add(list)
                    || confirmed_name.as_deref() != destination.raw_name()
                {
                    return Err(unavailable);
                }
                return Ok(Some(ListWrite::DeleteList { list: list.into() }));
            }
            ListChangeTarget::Rename {
                expected_name,
                name,
                color,
                ..
            } => {
                if expected_name.as_deref() != destination.raw_name()
                    || self.custom_lists.has_creation_add(list)
                    || pending()
                        .any(|pending| matches!(pending.target, ListChangeTarget::Rename { .. }))
                {
                    return Err(unavailable);
                }
                if let Some(color) = color {
                    Self::validate_list_color(*color)?;
                }
                let renamed = Some(name.as_str()) != destination.raw_name();
                let recoloured =
                    color.is_some_and(|color| Some(color) != destination.definition.color);
                if !renamed && !recoloured {
                    return Ok(None);
                }
                if renamed {
                    self.validate_list_name(name, Some(list))?;
                }
                let mut definition = destination.definition.clone();
                definition.name.clone_from(name);
                if let Some(color) = color {
                    definition.color = Some(*color);
                }
                return Ok(Some(ListWrite::WriteLabel(definition)));
            }
            ListChangeTarget::Create { .. } | ListChangeTarget::BatchCreate { .. } => {
                return Err(unavailable);
            }
        };
        let jid = Self::jid_of(id)
            .filter(|jid| {
                jid.to_non_ad_string() == *id && (jid.is_group() || jid.is_pn() || jid.is_lid())
            })
            .ok_or(unavailable)?;
        *id = self.canonical(&jid);
        if !matches!(self.archive.chat(id), Ok(Some(_))) {
            return Err(unavailable);
        }
        let members: Vec<_> = destination
            .chats
            .iter()
            .filter(|member| self.canonical(member) == *id)
            .collect();
        let is_member = !members.is_empty();
        let is_pending = pending().any(|pending| {
            pending
                .target
                .chat()
                .is_some_and(|chat| self.canonical_str(chat) == *id)
        });
        let wanted = match kind {
            ListChangeKind::AddChat => !is_member,
            ListChangeKind::RemoveChat => is_member,
        };
        if !wanted || is_pending {
            // The creation was already reported as the first half of one
            // result, so the second half must be reported as well.
            return if batch_chat && !is_pending && !wanted {
                Err(ListChangeOutcome::Confirmed)
            } else if batch_chat {
                Err(unavailable)
            } else if after_creation && is_member {
                Err(ListChangeOutcome::Confirmed)
            } else if after_creation {
                Err(unavailable)
            } else {
                Ok(None)
            };
        }
        let write = match kind {
            ListChangeKind::AddChat => ListWrite::AddChat {
                list: list.into(),
                jid,
            },
            ListChangeKind::RemoveChat => ListWrite::RemoveChat {
                list: list.into(),
                jids: members
                    .into_iter()
                    .map(|member| (member.to_string(), member.clone()))
                    .collect::<BTreeMap<_, _>>()
                    .into_values()
                    .collect(),
            },
        };
        Ok(Some(write))
    }

    pub(super) fn validate_list_name(
        &self,
        name: &str,
        except: Option<&str>,
    ) -> Result<(), ListChangeOutcome> {
        let unavailable = ListChangeOutcome::Unavailable;
        let stored = self.custom_lists.stored.as_deref().ok_or(unavailable)?;
        let taken = stored
            .iter()
            .filter(|list| Some(list.definition.id.as_str()) != except)
            .filter_map(StoredList::raw_name)
            .chain(
                self.custom_lists
                    .pending
                    .iter()
                    .filter(|pending| Some(pending.list.as_str()) != except)
                    .filter_map(|pending| pending.target.claimed_name()),
            );
        match list_name::problem(name, taken) {
            Some(ListNameProblem::Empty | ListNameProblem::TooLong) => {
                Err(ListChangeOutcome::Rejected)
            }
            Some(ListNameProblem::Taken) => Err(ListChangeOutcome::NameTaken),
            None => Ok(()),
        }
    }

    pub(super) fn validate_list_color(color: i32) -> Result<(), ListChangeOutcome> {
        if crate::model::list_color::LIST_COLORS.contains(&color) {
            Ok(())
        } else {
            Err(ListChangeOutcome::Rejected)
        }
    }

    /// Picks the identifier, colour and position of a new list and reserves
    /// the identifier. A requested colour is kept; otherwise the least used
    /// one is chosen. Nothing leaves the worker if any step fails.
    pub(super) fn plan_creation(
        &self,
        name: &str,
        color: &mut Option<i32>,
        list: &mut String,
    ) -> Result<ListWrite, ListChangeOutcome> {
        let unavailable = ListChangeOutcome::Unavailable;
        self.validate_list_name(name, None)?;
        if let Some(color) = *color {
            Self::validate_list_color(color)?;
        }
        let stored = self.custom_lists.stored.as_deref().ok_or(unavailable)?;
        let pending_colors = self
            .custom_lists
            .pending
            .iter()
            .filter_map(|pending| match &pending.target {
                ListChangeTarget::Create { color, .. }
                | ListChangeTarget::BatchCreate { color, .. } => Some(*color),
                _ => None,
            });
        let floor = self
            .archive
            .custom_list_id_floor()
            .map_err(|_| unavailable)?;
        let id = list_allocation::next_list_id(
            stored.iter().map(|list| list.definition.id.as_str()),
            floor,
        )
        .ok_or(unavailable)?;
        let chosen = color.unwrap_or_else(|| {
            crate::model::list_color::least_used_color(
                stored
                    .iter()
                    .map(|list| list.definition.color)
                    .chain(pending_colors),
            )
        });
        let position = list_allocation::next_order_index(
            stored.iter().map(|list| list.definition.order_index),
        );
        self.archive
            .reserve_custom_list_id(id)
            .map_err(|_| unavailable)?;
        let mut label = ChatLabel::custom(id.to_string(), name);
        label.color = Some(chosen);
        label.order_index = position;
        *color = Some(chosen);
        *list = label.id.clone();
        Ok(ListWrite::WriteLabel(label))
    }
}
