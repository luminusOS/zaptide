use super::*;

impl Worker {
    pub(super) fn apply_custom_list_view(&mut self, view: ChatLabelsView) -> bool {
        if !view.is_synced() {
            return false;
        }
        if self.store_custom_list_view(view) {
            self.emit_custom_lists();
        }
        true
    }

    pub(super) fn store_custom_list_view(&mut self, view: ChatLabelsView) -> bool {
        let lists = view
            .labels
            .iter()
            .map(|label| StoredList {
                definition: label.clone(),
                chats: view.chats_for_label(&label.id).cloned().collect(),
                editable: label.is_custom() && label.is_immutable != Some(true),
            })
            .collect();
        if self.custom_lists.stored.as_ref() == Some(&lists) {
            return false;
        }
        self.custom_lists.stored = Some(lists);
        true
    }

    pub(in crate::backend::worker) fn refresh_custom_list_alias(&self, lid: &str) {
        let matches_lid = |jid: &Jid| jid.is_lid() && jid.user_base() == lid;
        if self
            .custom_lists
            .stored
            .iter()
            .flatten()
            .flat_map(|list| &list.chats)
            .any(matches_lid)
            || self.custom_lists.pending.iter().any(|pending| {
                pending
                    .target
                    .chat()
                    .and_then(Self::jid_of)
                    .as_ref()
                    .is_some_and(matches_lid)
            })
        {
            self.emit_custom_lists();
        }
    }

    pub(super) fn emit_custom_lists(&self) {
        self.emit(Event::CustomLists(self.custom_lists.stored.as_ref().map(
            |lists| {
                lists
                    .iter()
                    .map(|list| {
                        let id = &list.definition.id;
                        let requests = || {
                            self.custom_lists
                                .pending
                                .iter()
                                .filter(|pending| &pending.list == id)
                        };
                        CustomChatList {
                            id: id.clone(),
                            name: list.raw_name().map(str::to_owned),
                            color: list.definition.color,
                            members: Arc::new(
                                list.chats.iter().map(|jid| self.canonical(jid)).collect(),
                            ),
                            editable: list.editable,
                            pending: self.pending_chats(id, ListChangeKind::AddChat),
                            pending_removal: self.pending_chats(id, ListChangeKind::RemoveChat),
                            pending_delete: requests().any(|pending| {
                                matches!(pending.target, ListChangeTarget::Delete { .. })
                            }),
                            pending_rename: requests().find_map(|pending| match &pending.target {
                                ListChangeTarget::Rename { name, .. } => Some(name.clone()),
                                _ => None,
                            }),
                            pending_creation_add: self.custom_lists.has_creation_add(id),
                        }
                    })
                    .collect()
            },
        )));
    }

    fn pending_chats(
        &self,
        list: &str,
        kind: ListChangeKind,
    ) -> Arc<std::collections::HashSet<String>> {
        Arc::new(
            self.custom_lists
                .pending
                .iter()
                .filter(|pending| pending.list == list)
                .filter_map(|pending| {
                    pending
                        .target
                        .membership()
                        .filter(|(pending_kind, _)| *pending_kind == kind)
                        .map(|(_, id)| self.canonical_str(id))
                })
                .collect(),
        )
    }
}
