use super::*;

impl Worker {
    /// Starts the additions that wait for a list that is now confirmed. Only
    /// the entry points call this, so a confirmation never starts a write
    /// from inside the settlement that found it.
    pub(super) async fn start_follow_ups(&mut self) {
        while let Some(CreationFollowUp {
            mut pending,
            client,
        }) = self.custom_lists.follow_ups.pop_front()
        {
            match self.prepare_follow_up(&mut pending, &client).await {
                Ok(()) => {
                    self.custom_lists.pending.push(pending);
                    self.emit_custom_lists();
                }
                Err(outcome) => {
                    self.emit_custom_lists();
                    self.list_change_ended(pending.target, pending.list, pending.list_name, outcome)
                }
            }
        }
        let mut processed_batch = false;
        while let Some(mut follow_up) = self.custom_lists.batch_follow_ups.pop_front() {
            processed_batch = true;
            match self.prepare_batch_follow_up(&mut follow_up).await {
                Ok(()) => {
                    self.custom_lists.pending.push(follow_up.pending);
                }
                Err(outcome) => {
                    let pending = follow_up.pending;
                    self.list_change_ended(
                        pending.target,
                        pending.list,
                        pending.list_name,
                        outcome,
                    );
                }
            }
        }
        if processed_batch {
            self.emit_custom_lists();
        }
    }

    pub(super) async fn prepare_batch_follow_up(
        &mut self,
        follow_up: &mut BatchFollowUp,
    ) -> Result<(), ListChangeOutcome> {
        let unavailable = ListChangeOutcome::Unavailable;
        if !self.status.is_connected()
            || self.custom_lists.recovery.in_progress()
            || !self
                .custom_lists
                .client
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &follow_up.client))
            || !self.custom_list_account_proven(&follow_up.client)
        {
            return Err(unavailable);
        }
        let pending = &mut follow_up.pending;
        let view = pending
            .read_in_scope()
            .await
            .filter(ChatLabelsView::is_synced)
            .ok_or(unavailable)?;
        let ListChangeTarget::CorrelatedChat {
            definition: Some(definition),
            ..
        } = &pending.target
        else {
            return Err(unavailable);
        };
        if !view
            .labels
            .iter()
            .any(|label| same_definition(definition, label))
        {
            return Err(unavailable);
        }
        let definition = definition.clone();
        let members = view.chats_for_label(&pending.list).cloned().collect();
        self.store_custom_list_view(view);
        if !self.custom_list_account_proven(&follow_up.client) {
            return Err(unavailable);
        }
        let write = self
            .validate_list_write(&mut pending.target, &mut pending.list)?
            .ok_or(unavailable)?;
        self.custom_lists.last_request = self.custom_lists.last_request.wrapping_add(1);
        pending.request = self.custom_lists.last_request;
        follow_up
            .continuation
            .send(ScopedAddition {
                change: ValidatedChange {
                    request: pending.request,
                    write,
                },
                definition,
                members,
                dispatch: pending.dispatch.clone(),
            })
            .map_err(|_| unavailable)
    }

    pub(super) async fn prepare_follow_up(
        &mut self,
        pending: &mut PendingListChange,
        client: &Arc<Client>,
    ) -> Result<(), ListChangeOutcome> {
        let unavailable = ListChangeOutcome::Unavailable;
        if !self.status.is_connected()
            || self.custom_lists.recovery.in_progress()
            || !self
                .custom_lists
                .client
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, client))
            || !self.custom_list_account_proven(client)
        {
            return Err(unavailable);
        }
        let view = pending
            .read_in_scope()
            .await
            .filter(ChatLabelsView::is_synced)
            .ok_or(unavailable)?;
        let ListChangeTarget::Created { definition, .. } = &pending.target else {
            return Err(unavailable);
        };
        if !view
            .labels
            .iter()
            .any(|label| same_definition(definition, label))
        {
            return Err(unavailable);
        }
        let definition = definition.clone();
        let members = view.chats_for_label(&pending.list).cloned().collect();
        self.store_custom_list_view(view);
        if !self.custom_list_account_proven(client) {
            return Err(unavailable);
        }
        let write = self
            .validate_list_write(&mut pending.target, &mut pending.list)?
            .ok_or(unavailable)?;
        self.custom_lists.last_request = self.custom_lists.last_request.wrapping_add(1);
        pending.request = self.custom_lists.last_request;
        let change = ValidatedChange {
            request: pending.request,
            write,
        };
        pending
            .continuation
            .take()
            .ok_or(unavailable)?
            .send(ScopedAddition {
                change,
                definition,
                members,
                dispatch: None,
            })
            .map_err(|_| unavailable)
    }

    pub(super) async fn update_custom_lists(
        &mut self,
        client: &Client,
        view: ChatLabelsView,
    ) -> bool {
        if !self.custom_list_account_proven(client) {
            self.reset_label_observation();
            return false;
        }
        self.note_label_baseline(client, &view).await;
        if !self.apply_custom_list_view(view) {
            return false;
        }
        let mut position = 0;
        while let Some(pending) = self.custom_lists.pending.get(position) {
            let list = self
                .custom_lists
                .stored
                .iter()
                .flatten()
                .find(|list| list.definition.id == pending.list);
            let pending_is_visible = list.is_some();
            let candidate = projection::projected_list_change(
                &pending.target,
                list.map(StoredList::projected),
                |id| self.canonical_str(id),
                |jid| self.canonical(jid),
            );
            let mut definition = None;
            let mut uncertain_definition = false;
            let guarded_definition = match &pending.target {
                ListChangeTarget::Created { definition, .. } => Some(definition),
                ListChangeTarget::CorrelatedChat { definition, .. } => definition.as_ref(),
                _ => None,
            };
            let outcome = if let Some(definition) = guarded_definition {
                match pending.scoped_view().await {
                    Ok(view) if view.is_synced() && self.custom_list_account_proven(client) => {
                        match view
                            .labels
                            .iter()
                            .find(|label| same_definition(definition, label))
                        {
                            Some(label) => projection::projected_list_change(
                                &pending.target,
                                Some(projected_label(&view, label)),
                                |id| self.canonical_str(id),
                                |jid| self.canonical(jid),
                            ),
                            None => {
                                uncertain_definition = true;
                                Some(ListChangeOutcome::Unavailable)
                            }
                        }
                    }
                    Err(AppStateError::StaleConnection) => {
                        uncertain_definition = true;
                        Some(ListChangeOutcome::Unavailable)
                    }
                    _ => None,
                }
            } else if let Some(outcome) = candidate
                && let Some(view) = pending
                    .read_in_scope()
                    .await
                    .filter(ChatLabelsView::is_synced)
                && self.custom_list_account_proven(client)
            {
                let label = view.labels.iter().find(|label| label.id == pending.list);
                if projection::projected_list_change(
                    &pending.target,
                    label.map(|label| projected_label(&view, label)),
                    |id| self.canonical_str(id),
                    |jid| self.canonical(jid),
                ) == Some(outcome)
                {
                    if outcome == ListChangeOutcome::Unavailable
                        && matches!(
                            pending.target,
                            ListChangeTarget::CorrelatedChat { .. }
                                | ListChangeTarget::Rename { batch: Some(_), .. }
                        )
                    {
                        uncertain_definition = true;
                    }
                    definition = label.cloned();
                    Some(outcome)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(outcome) = outcome {
                let mut pending = self.custom_lists.pending.remove(position);
                if let Some(cancel) = pending.initial_cancel.take() {
                    cancel.send_replace(true);
                }
                let dispatched = pending.dispatch.as_ref().is_none_or(|state| state.cancel());
                let outcome = match (&mut pending.target, definition) {
                    (ListChangeTarget::BatchCreate { members, batch, .. }, Some(definition))
                        if outcome == ListChangeOutcome::Confirmed =>
                    {
                        if let (Some(client), Some(continuation)) =
                            (&self.custom_lists.client, &pending.batch_continuation)
                        {
                            for (index, id) in std::mem::take(members).into_iter().enumerate() {
                                self.custom_lists.batch_follow_ups.push_back(BatchFollowUp {
                                    client: client.clone(),
                                    continuation: continuation.clone(),
                                    pending: PendingListChange {
                                        request: 0,
                                        target: ListChangeTarget::CorrelatedChat {
                                            kind: ListChangeKind::AddChat,
                                            requested: id.clone(),
                                            id,
                                            index,
                                            batch: batch.clone(),
                                            definition: Some(definition.clone()),
                                        },
                                        list: pending.list.clone(),
                                        list_name: pending.list_name.clone(),
                                        scoped_reads: pending.scoped_reads.clone(),
                                        continuation: None,
                                        batch_continuation: None,
                                        dispatch: Some(Arc::new(Dispatch::new())),
                                        session_cancel: pending.session_cancel.clone(),
                                        initial_cancel: None,
                                    },
                                });
                            }
                        }
                        outcome
                    }
                    (
                        ListChangeTarget::Create {
                            then_add: Some(chat),
                            ..
                        },
                        Some(definition),
                    ) if outcome == ListChangeOutcome::Confirmed => {
                        pending.target = ListChangeTarget::Created {
                            id: std::mem::take(chat),
                            definition,
                        };
                        if let Some(client) = &self.custom_lists.client {
                            self.custom_lists.follow_ups.push_back(CreationFollowUp {
                                pending,
                                client: client.clone(),
                            });
                            self.emit_custom_lists();
                            continue;
                        }
                        ListChangeOutcome::Unavailable
                    }
                    _ => outcome,
                };
                if pending_is_visible {
                    self.emit_custom_lists();
                }
                if uncertain_definition
                    && matches!(
                        pending.target,
                        ListChangeTarget::CorrelatedChat { .. }
                            | ListChangeTarget::Rename { batch: Some(_), .. }
                    )
                {
                    self.batch_change_interrupted(pending.target, Some(pending.list), dispatched);
                } else {
                    self.list_change_ended(
                        pending.target,
                        pending.list,
                        pending.list_name,
                        outcome,
                    );
                }
            } else {
                position += 1;
            }
        }
        true
    }
}
