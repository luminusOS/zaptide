use super::*;

pub(super) fn projected_list_change(
    target: &ListChangeTarget,
    list: Option<ProjectedList<'_>>,
    canonical_str: impl Fn(&str) -> String,
    canonical: impl Fn(&Jid) -> String,
) -> Option<ListChangeOutcome> {
    match target {
        ListChangeTarget::Create { name, color, .. }
        | ListChangeTarget::BatchCreate { name, color, .. } => {
            let list = list?;
            let same = list.editable && list.name == name.as_str() && list.color == *color;
            Some(if same {
                ListChangeOutcome::Confirmed
            } else {
                ListChangeOutcome::Conflict
            })
        }
        ListChangeTarget::Delete { .. } => match list {
            None => Some(ListChangeOutcome::Confirmed),
            Some(list) if list.editable => None,
            Some(_) => Some(ListChangeOutcome::Unavailable),
        },
        ListChangeTarget::Rename { name, color, .. } => match list {
            Some(list) if list.editable => (list.name == name
                && color.is_none_or(|color| list.color == Some(color)))
            .then_some(ListChangeOutcome::Confirmed),
            _ => Some(ListChangeOutcome::Unavailable),
        },
        ListChangeTarget::Chat { .. }
        | ListChangeTarget::BatchChat { .. }
        | ListChangeTarget::CorrelatedChat { .. }
        | ListChangeTarget::Created { .. } => {
            let Some(list) = list.filter(|list| list.editable) else {
                return Some(ListChangeOutcome::Unavailable);
            };
            let (kind, id) = target.membership()?;
            let chat = canonical_str(id);
            let present = list.members.iter().any(|member| canonical(member) == chat);
            match kind {
                ListChangeKind::AddChat if present => Some(ListChangeOutcome::Confirmed),
                ListChangeKind::RemoveChat if !present => Some(ListChangeOutcome::Confirmed),
                ListChangeKind::AddChat | ListChangeKind::RemoveChat => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(editable: bool, name: &str, color: Option<i32>) -> ProjectedList<'_> {
        ProjectedList {
            editable,
            name,
            color,
            members: Vec::new(),
        }
    }

    fn evaluate(
        target: &ListChangeTarget,
        list: Option<ProjectedList<'_>>,
    ) -> Option<ListChangeOutcome> {
        projected_list_change(target, list, |id| id.to_owned(), |jid| jid.to_string())
    }

    #[test]
    fn creation_requires_matching_editable_definition() {
        let target = ListChangeTarget::Create {
            name: "List".into(),
            color: Some(1),
            then_add: None,
        };
        assert_eq!(evaluate(&target, None), None);
        assert_eq!(
            evaluate(&target, Some(list(true, "List", Some(1)))),
            Some(ListChangeOutcome::Confirmed)
        );
        assert_eq!(
            evaluate(&target, Some(list(false, "List", Some(1)))),
            Some(ListChangeOutcome::Conflict)
        );
        assert_eq!(
            evaluate(&target, Some(list(true, "List", Some(2)))),
            Some(ListChangeOutcome::Conflict)
        );
    }

    #[test]
    fn deletion_confirms_only_absence() {
        let target = ListChangeTarget::Delete {
            confirmed_name: None,
        };
        assert_eq!(evaluate(&target, None), Some(ListChangeOutcome::Confirmed));
        assert_eq!(evaluate(&target, Some(list(true, "List", None))), None);
        assert_eq!(
            evaluate(&target, Some(list(false, "List", None))),
            Some(ListChangeOutcome::Unavailable)
        );
    }

    #[test]
    fn rename_requires_name_and_requested_color() {
        let target = ListChangeTarget::Rename {
            expected_name: None,
            name: "New".into(),
            color: Some(2),
            batch: None,
        };
        assert_eq!(
            evaluate(&target, Some(list(true, "New", Some(2)))),
            Some(ListChangeOutcome::Confirmed)
        );
        assert_eq!(evaluate(&target, Some(list(true, "New", Some(1)))), None);
        assert_eq!(
            evaluate(&target, None),
            Some(ListChangeOutcome::Unavailable)
        );
    }

    #[test]
    fn membership_compares_canonical_aliases() {
        let member = "12345@lid".parse::<Jid>().unwrap();
        let target = |kind| ListChangeTarget::Chat {
            kind,
            id: "12345@s.whatsapp.net".into(),
        };
        let list = || ProjectedList {
            editable: true,
            name: "List",
            color: None,
            members: vec![&member],
        };
        let canonical_str = |_: &str| "same-chat".to_owned();
        let canonical = |_: &Jid| "same-chat".to_owned();
        assert_eq!(
            projected_list_change(
                &target(ListChangeKind::AddChat),
                Some(list()),
                canonical_str,
                canonical,
            ),
            Some(ListChangeOutcome::Confirmed)
        );
        assert_eq!(
            projected_list_change(
                &target(ListChangeKind::RemoveChat),
                Some(list()),
                canonical_str,
                canonical,
            ),
            None
        );
        let other = |_: &Jid| "another-chat".to_owned();
        assert_eq!(
            projected_list_change(
                &target(ListChangeKind::AddChat),
                Some(list()),
                canonical_str,
                other,
            ),
            None
        );
        assert_eq!(
            projected_list_change(
                &target(ListChangeKind::RemoveChat),
                Some(list()),
                canonical_str,
                other,
            ),
            Some(ListChangeOutcome::Confirmed)
        );
        assert_eq!(
            projected_list_change(
                &target(ListChangeKind::RemoveChat),
                Some(ProjectedList {
                    members: Vec::new(),
                    ..list()
                }),
                canonical_str,
                canonical,
            ),
            Some(ListChangeOutcome::Confirmed)
        );
        assert_eq!(
            projected_list_change(
                &target(ListChangeKind::AddChat),
                Some(ProjectedList {
                    members: Vec::new(),
                    ..list()
                }),
                canonical_str,
                canonical,
            ),
            None
        );
    }
}
