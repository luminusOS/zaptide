use super::*;

enum ListScope<'a> {
    Sdk(GuardedLabels<'a>),
    #[cfg(test)]
    Fake {
        client: &'a Arc<Client>,
        writer: ListWriter,
        withdrawal: Option<whatsapp_rust::wacore::runtime::ShutdownSignal>,
    },
}

impl ListScope<'_> {
    async fn view(&self) -> Result<ChatLabelsView, AppStateError> {
        match self {
            Self::Sdk(guard) => guard.view().await,
            #[cfg(test)]
            Self::Fake {
                client, withdrawal, ..
            } => {
                let withdrawn = || withdrawal.as_ref().is_some_and(|signal| signal.is_fired());
                if withdrawn() {
                    return Err(AppStateError::StaleConnection);
                }
                let view = client.labels().view().await;
                if withdrawn() {
                    Err(AppStateError::StaleConnection)
                } else {
                    view
                }
            }
        }
    }

    async fn send(&self, write: ListWrite) -> LabelWriteResult {
        match self {
            Self::Sdk(guard) => write.send(guard).await,
            #[cfg(test)]
            Self::Fake { client, writer, .. } => writer((*client).clone(), write).await,
        }
    }
}

impl ListWrite {
    async fn send(self, guard: &GuardedLabels<'_>) -> LabelWriteResult {
        match self {
            Self::AddChat { list, jid } => guard.add_chat_label(&list, &jid).await,
            Self::RemoveChat { list, jids } => match jids.as_slice() {
                [jid] => guard.remove_chat_label(&list, jid).await,
                _ => {
                    let changes: Vec<_> = jids
                        .iter()
                        .map(|chat_jid| ChatLabelChange::Remove {
                            label_id: &list,
                            chat_jid,
                        })
                        .collect();
                    guard.apply_chat_labels(&changes).await
                }
            },
            Self::DeleteList { list } => guard.delete_label(&list).await,
            Self::WriteLabel(label) => guard.write_label(&label).await,
        }
    }
}

fn complete_change(
    commands: &tokio::sync::mpsc::UnboundedSender<Command>,
    generation: u64,
    request: u64,
    result: LabelWriteResult,
) {
    let _ = Completion {
        generation,
        done: Done::ListChangeFinished {
            request,
            // For guarded writes, InvalidRequest comes from validation or encoding
            // before dispatch. Other errors can hide a lost reply after send.
            reconcile: !matches!(result, Err(AppStateError::InvalidRequest(_))),
        },
    }
    .send(commands);
}

impl Worker {
    pub(super) async fn start_list_change(
        &mut self,
        mut target: ListChangeTarget,
        mut list: String,
        list_name: String,
    ) {
        let list_name = Some(list_name);
        let Some(client) = self.custom_lists.client.clone() else {
            return self.list_change_ended(target, list, list_name, ListChangeOutcome::Unavailable);
        };
        if !matches!(self.status, LinkStatus::Connected)
            || self.custom_lists.recovery.in_progress()
            || !self.custom_list_account_proven(&client)
        {
            return self.list_change_ended(target, list, list_name, ListChangeOutcome::Unavailable);
        }
        let commands = self.commands.clone();
        let generation = self.session_generation;
        #[cfg(test)]
        let writer = self.custom_lists.writer.clone();
        #[cfg(test)]
        let withdrawal = self.custom_lists.withdrawal.clone();
        let (validated_tx, validated_rx) = oneshot::channel::<ValidatedChange>();
        let (view_tx, view_rx) = oneshot::channel();
        let (scoped_reads, mut reads) = mpsc::channel::<ScopedListRead>(1);
        let (continuation, continued) = oneshot::channel::<ScopedAddition>();
        let (batch_continuation, mut batch_continued) = mpsc::unbounded_channel::<ScopedAddition>();
        let (session_cancel, cancellation) = watch::channel(false);
        let task_cancel = session_cancel.clone();
        let (initial_cancel, mut initial_cancellation) = watch::channel(false);
        let task_initial_cancel = initial_cancel.clone();
        let guarded_client = client.clone();
        // The SDK guard borrows the client. Keep it in this task for both the
        // write and settlement reads, which can arrive before the write returns.
        tokio::spawn(async move {
            let _keep_cancel = task_cancel;
            let _keep_initial_cancel = task_initial_cancel;
            #[cfg(test)]
            let fake = writer.map(|writer| ListScope::Fake {
                client: &guarded_client,
                writer,
                withdrawal,
            });
            #[cfg(not(test))]
            let fake: Option<ListScope<'_>> = None;
            let Some(scope) =
                fake.or_else(|| guarded_client.labels().guard().ok().map(ListScope::Sdk))
            else {
                return;
            };
            let Ok(view) = scope.view().await else {
                return;
            };
            if view_tx.send(view).is_ok()
                && let Ok(ValidatedChange { request, write }) = validated_rx.await
            {
                let sending = async {
                    let mut cancellation = cancellation.clone();
                    tokio::select! {
                        biased;
                        _ = cancellation.wait_for(|cancelled| *cancelled) => complete_change(&commands, generation, request, Err(AppStateError::StaleConnection)),
                        _ = initial_cancellation.wait_for(|cancelled| *cancelled) => complete_change(&commands, generation, request, Err(AppStateError::StaleConnection)),
                        result = scope.send(write) => complete_change(&commands, generation, request, result),
                    }
                };
                let reading = async {
                    while let Some(reply) = reads.recv().await {
                        let result = scope.view().await;
                        let stale = matches!(result, Err(AppStateError::StaleConnection));
                        let _ = reply.send(result);
                        if stale {
                            break;
                        }
                    }
                };
                let adding = async {
                    let mut cancellation = cancellation.clone();
                    if let Ok(ScopedAddition {
                        change: ValidatedChange { request, write },
                        definition,
                        members,
                        ..
                    }) = continued.await
                    {
                        // The worker validated these members and the chat in its archive.
                        // Do not send if that snapshot changed while handing off the write.
                        let write_future = async {
                            match scope.view().await {
                                Ok(view)
                                    if view.is_synced()
                                        && view
                                            .labels
                                            .iter()
                                            .any(|label| same_definition(&definition, label))
                                        && view
                                            .chats_for_label(&definition.id)
                                            .eq(members.iter()) =>
                                {
                                    scope.send(write).await
                                }
                                _ => Err(AppStateError::InvalidRequest(
                                    "list or membership changed before the continuation".into(),
                                )),
                            }
                        };
                        tokio::select! {
                            biased;
                            _ = cancellation.wait_for(|cancelled| *cancelled) => complete_change(&commands, generation, request, Err(AppStateError::StaleConnection)),
                            result = write_future => complete_change(&commands, generation, request, result),
                        }
                    }
                };
                let adding_batch = async {
                    let mut writes = FuturesUnordered::new();
                    let mut closed = false;
                    loop {
                        tokio::select! {
                            addition = batch_continued.recv(), if !closed => {
                                if let Some(ScopedAddition { change: ValidatedChange { request, write }, definition, members, dispatch }) = addition {
                                    let scope = &scope;
                                    let commands = &commands;
                                    writes.push(async move {
                                        let Some(dispatch) = dispatch else { return };
                                        let write_future = async {
                                        match scope.view().await {
                                            Ok(view)
                                                if view.is_synced()
                                                    && view.labels.iter().any(|label| same_definition(&definition, label))
                                                    && view.chats_for_label(&definition.id).eq(members.iter())
                                                    && dispatch.state.compare_exchange(QUEUED, DISPATCHED, Ordering::AcqRel, Ordering::Acquire).is_ok() =>
                                            {
                                                scope.send(write).await
                                            }
                                            _ => Err(AppStateError::InvalidRequest(
                                                "list or membership changed before the continuation".into(),
                                            )),
                                        }
                                        };
                                        tokio::select! {
                                            biased;
                                            _ = dispatch.cancelled.notified() => {}
                                            result = write_future => complete_change(commands, generation, request, result),
                                        }
                                    });
                                } else {
                                    closed = true;
                                }
                            }
                            Some(()) = writes.next(), if !writes.is_empty() => {}
                            else => break,
                        }
                    }
                };
                tokio::join!(sending, reading, adding, adding_batch);
            }
        });
        let projection_ok = match view_rx.await {
            Ok(view) => {
                self.update_custom_lists(&client, view).await
                    && self.custom_list_account_proven(&client)
            }
            Err(_) => false,
        };
        if !projection_ok {
            return self.list_change_ended(target, list, list_name, ListChangeOutcome::Unavailable);
        }
        let write = match self.validate_list_write(&mut target, &mut list) {
            Ok(Some(write)) => write,
            Ok(None) => {
                if matches!(target, ListChangeTarget::Rename { batch: Some(_), .. }) {
                    self.list_change_ended(target, list, list_name, ListChangeOutcome::Confirmed);
                }
                return;
            }
            Err(outcome) => return self.list_change_ended(target, list, list_name, outcome),
        };
        self.custom_lists.last_request = self.custom_lists.last_request.wrapping_add(1);
        let request = self.custom_lists.last_request;
        if validated_tx
            .send(ValidatedChange { request, write })
            .is_err()
        {
            return self.list_change_ended(target, list, list_name, ListChangeOutcome::Unavailable);
        }
        let continuation = matches!(
            &target,
            ListChangeTarget::Create {
                then_add: Some(_),
                ..
            }
        )
        .then_some(continuation);
        let batch_continuation =
            matches!(&target, ListChangeTarget::BatchCreate { .. }).then_some(batch_continuation);
        self.custom_lists.pending.push(PendingListChange {
            request,
            target,
            list,
            list_name,
            scoped_reads,
            continuation,
            batch_continuation,
            dispatch: None,
            session_cancel: Some(session_cancel),
            initial_cancel: Some(initial_cancel),
        });
        self.emit_custom_lists();
    }
}
