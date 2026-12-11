use super::list_allocation;
use super::*;
mod recovery;
use crate::model::list_name::{self, ListNameProblem};
use crate::model::{CustomChatList, ListChangeKind, ListChangeOutcome};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU8, Ordering};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use whatsapp_rust::wacore::types::labels::{ChatLabel, ChatLabelsView};
use whatsapp_rust::{AppStateError, ChatLabelChange, GuardedLabels, LabelWriteOutcome};

const QUEUED: u8 = 0;
const DISPATCHED: u8 = 1;
const CANCELLED: u8 = 2;

struct Dispatch {
    state: AtomicU8,
    cancelled: Notify,
}

impl Dispatch {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(QUEUED),
            cancelled: Notify::new(),
        }
    }

    fn cancel(&self) -> bool {
        let sent = self.state.swap(CANCELLED, Ordering::AcqRel) == DISPATCHED;
        self.cancelled.notify_one();
        sent
    }
}

#[derive(Default)]
pub(super) struct CustomLists {
    pub(super) client: Option<Arc<Client>>,
    stored: Option<Vec<StoredList>>,
    ticks_since_read: u32,
    last_request: u64,
    pending: Vec<PendingListChange>,
    follow_ups: VecDeque<CreationFollowUp>,
    batch_follow_ups: VecDeque<BatchFollowUp>,
    recovery: recovery::Recovery,
    #[cfg(test)]
    refreshes: usize,
    #[cfg(test)]
    writer: Option<ListWriter>,
    #[cfg(test)]
    withdrawal: Option<whatsapp_rust::wacore::runtime::ShutdownSignal>,
}

impl CustomLists {
    fn has_creation_add(&self, list: &str) -> bool {
        self.pending
            .iter()
            .chain(self.follow_ups.iter().map(|follow_up| &follow_up.pending))
            .any(|pending| {
                pending.list == list
                    && matches!(
                        pending.target,
                        ListChangeTarget::Created { .. }
                            | ListChangeTarget::CorrelatedChat {
                                definition: Some(_),
                                ..
                            }
                    )
            })
            || self
                .batch_follow_ups
                .iter()
                .any(|follow_up| follow_up.pending.list == list)
    }
}

/// One change to a list, as the SDK sends it.
pub(super) enum ListWrite {
    AddChat {
        list: String,
        jid: Jid,
    },
    /// Every stored ID of the chat: each one is its own association.
    RemoveChat {
        list: String,
        jids: Vec<Jid>,
    },
    DeleteList {
        list: String,
    },
    /// Creates or replaces a complete list definition.
    WriteLabel(ChatLabel),
}

/// Sends one list write through the SDK. Tests replace it.
#[cfg(test)]
pub(super) type ListWriter = Arc<
    dyn Fn(
            Arc<Client>,
            ListWrite,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LabelWriteResult> + Send>>
        + Send
        + Sync,
>;

struct PendingListChange {
    request: u64,
    target: ListChangeTarget,
    list: String,
    list_name: Option<String>,
    scoped_reads: mpsc::Sender<ScopedListRead>,
    continuation: Option<oneshot::Sender<ScopedAddition>>,
    batch_continuation: Option<mpsc::UnboundedSender<ScopedAddition>>,
    dispatch: Option<Arc<Dispatch>>,
    session_cancel: Option<watch::Sender<bool>>,
    initial_cancel: Option<watch::Sender<bool>>,
}

struct CreationFollowUp {
    pending: PendingListChange,
    client: Arc<Client>,
}

#[derive(Clone)]
pub(super) struct BatchContext {
    pub(super) id: u64,
    pub(super) results: mpsc::UnboundedSender<crate::backend::ListBatchResult>,
}

impl BatchContext {
    fn report(
        &self,
        list: Option<String>,
        operation: crate::backend::ListBatchOperation,
        status: crate::backend::ListBatchStatus,
    ) {
        let _ = self.results.send(crate::backend::ListBatchResult {
            batch_id: self.id,
            list,
            operation,
            status,
        });
    }
}

struct BatchFollowUp {
    client: Arc<Client>,
    pending: PendingListChange,
    continuation: mpsc::UnboundedSender<ScopedAddition>,
}

struct ScopedAddition {
    change: ValidatedChange,
    definition: ChatLabel,
    members: Vec<Jid>,
    dispatch: Option<Arc<Dispatch>>,
}

fn same_definition(before: &ChatLabel, after: &ChatLabel) -> bool {
    if before.id != after.id {
        return false;
    }
    let mut before = before.clone();
    let mut after = after.clone();
    before.action_timestamp_ms = None;
    after.action_timestamp_ms = None;
    before == after
}

pub(super) enum ListChangeTarget {
    Chat {
        kind: ListChangeKind,
        id: String,
    },
    BatchChat {
        kind: ListChangeKind,
        id: String,
    },
    CorrelatedChat {
        kind: ListChangeKind,
        id: String,
        requested: String,
        index: usize,
        batch: BatchContext,
        definition: Option<ChatLabel>,
    },
    Delete {
        confirmed_name: Option<String>,
    },
    Rename {
        expected_name: Option<String>,
        name: String,
        color: Option<i32>,
        batch: Option<BatchContext>,
    },
    /// A new list. Without a requested colour the worker picks one once it
    /// has read the view.
    Create {
        name: String,
        color: Option<i32>,
        then_add: Option<String>,
    },
    BatchCreate {
        name: String,
        color: Option<i32>,
        members: Vec<String>,
        batch: BatchContext,
    },
    /// The addition that follows a creation the projection has confirmed.
    Created {
        id: String,
        definition: ChatLabel,
    },
}

impl ListChangeTarget {
    fn chat(&self) -> Option<&str> {
        self.membership().map(|(_, id)| id)
    }

    fn membership(&self) -> Option<(ListChangeKind, &str)> {
        match self {
            Self::Chat { kind, id }
            | Self::BatchChat { kind, id }
            | Self::CorrelatedChat { kind, id, .. } => Some((*kind, id)),
            Self::Created { id, .. } => Some((ListChangeKind::AddChat, id)),
            Self::Delete { .. }
            | Self::Create { .. }
            | Self::BatchCreate { .. }
            | Self::Rename { .. } => None,
        }
    }

    fn claimed_name(&self) -> Option<&str> {
        match self {
            Self::Create { name, .. }
            | Self::BatchCreate { name, .. }
            | Self::Rename { name, .. } => Some(name),
            Self::Chat { .. }
            | Self::BatchChat { .. }
            | Self::CorrelatedChat { .. }
            | Self::Delete { .. }
            | Self::Created { .. } => None,
        }
    }
}

/// A list as a projection shows it, whether read from the stored copy or
/// from the view a guard returned.
struct ProjectedList<'a> {
    editable: bool,
    name: &'a str,
    color: Option<i32>,
    members: Vec<&'a Jid>,
}

fn projected_label<'a>(view: &'a ChatLabelsView, label: &'a ChatLabel) -> ProjectedList<'a> {
    ProjectedList {
        editable: label.is_custom() && label.is_immutable != Some(true),
        name: &label.name,
        color: label.color,
        members: view.chats_for_label(&label.id).collect(),
    }
}

type ScopedListRead = oneshot::Sender<Result<ChatLabelsView, AppStateError>>;
type LabelWriteResult = Result<LabelWriteOutcome, AppStateError>;

impl PendingListChange {
    async fn read_in_scope(&self) -> Option<ChatLabelsView> {
        self.scoped_view().await.ok()
    }

    async fn scoped_view(&self) -> Result<ChatLabelsView, AppStateError> {
        let (reply, view) = oneshot::channel();
        self.scoped_reads
            .send(reply)
            .await
            .map_err(|_| AppStateError::StaleConnection)?;
        view.await.map_err(|_| AppStateError::StaleConnection)?
    }
}

struct ValidatedChange {
    request: u64,
    write: ListWrite,
}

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

/// Worker ticks between local rereads: 30 seconds at the five second tick.
const REREAD_EVERY_TICKS: u32 = 6;

#[derive(Clone, PartialEq, Eq)]
struct StoredList {
    definition: ChatLabel,
    chats: Vec<Jid>,
    editable: bool,
}

impl StoredList {
    fn raw_name(&self) -> Option<&str> {
        let name = self.definition.name.as_str();
        (!name.is_empty()).then_some(name)
    }

    fn projected(&self) -> ProjectedList<'_> {
        ProjectedList {
            editable: self.editable,
            name: &self.definition.name,
            color: self.definition.color,
            members: self.chats.iter().collect(),
        }
    }
}

impl Worker {
    /// Reads the SDK's persisted projection; returns whether it was a
    /// verified, complete baseline.
    pub(super) async fn refresh_custom_lists(&mut self) -> bool {
        self.read_custom_lists().await == ListRefreshOutcome::Synced
    }

    pub(super) async fn read_custom_lists(&mut self) -> ListRefreshOutcome {
        let Some(client) = self.custom_lists.client.clone() else {
            return ListRefreshOutcome::Failed;
        };
        if !self.custom_list_account_proven(&client) {
            self.reset_label_observation();
            return ListRefreshOutcome::Failed;
        }
        #[cfg(test)]
        {
            self.custom_lists.refreshes += 1;
        }
        let outcome = match client.labels().view().await {
            Ok(view) if self.custom_list_account_proven(&client) => {
                if self.update_custom_lists(&client, view).await {
                    ListRefreshOutcome::Synced
                } else {
                    ListRefreshOutcome::Unavailable
                }
            }
            Ok(_) => {
                self.reset_label_observation();
                ListRefreshOutcome::Failed
            }
            Err(_) => {
                self.reset_label_observation();
                log::warn!("could not read the persisted custom lists");
                ListRefreshOutcome::Failed
            }
        };
        self.start_follow_ups().await;
        self.refresh_lists_updating();
        outcome
    }

    /// Starts the additions that wait for a list that is now confirmed. Only
    /// the entry points call this, so a confirmation never starts a write
    /// from inside the settlement that found it.
    async fn start_follow_ups(&mut self) {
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

    async fn prepare_batch_follow_up(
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

    async fn prepare_follow_up(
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

    /// The persisted projection belongs to the device store, which can hold
    /// another account than the archive. It is read only once the store's own
    /// identity matches the archive's on a field both sides know.
    fn custom_list_account_proven(&self, client: &Client) -> bool {
        let mut matched = false;
        for (archived, device) in [
            (self.identity.me_pn.as_deref(), client.pn()),
            (self.identity.me_lid.as_deref(), client.lid()),
        ] {
            if let (Some(archived), Some(device)) = (archived, device) {
                if archived != device.to_non_ad_string() {
                    return false;
                }
                matched = true;
            }
        }
        matched
    }

    /// The SDK signals no commit that leaves the labels without a mutation,
    /// such as a snapshot that removes every list. A connected, validated
    /// session therefore rereads the local projection every few ticks. It
    /// never asks the server for anything.
    pub(super) async fn maintain_custom_lists(&mut self) {
        self.reread_custom_lists_on_tick().await;
        self.recover_custom_lists_on_tick().await;
    }

    async fn reread_custom_lists_on_tick(&mut self) {
        if self.custom_lists.client.is_none() || !matches!(self.status, LinkStatus::Connected) {
            self.custom_lists.ticks_since_read = 0;
            return;
        }
        self.custom_lists.ticks_since_read += 1;
        let replay_dirty = self.take_expired_replay_reread();
        if !replay_dirty && self.custom_lists.ticks_since_read < REREAD_EVERY_TICKS {
            return;
        }
        self.custom_lists.ticks_since_read = 0;
        self.refresh_custom_lists().await;
    }

    /// Sends a change to an editable list. Only a later committed read may
    /// confirm it, regardless of the SDK reply.
    pub(super) async fn change_list(
        &mut self,
        target: ListChangeTarget,
        list: String,
        list_name: String,
    ) {
        self.start_list_change(target, list, list_name).await;
        self.start_follow_ups().await;
    }

    async fn start_list_change(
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

    fn validate_list_write(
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

    fn validate_list_name(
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

    fn validate_list_color(color: i32) -> Result<(), ListChangeOutcome> {
        if crate::model::list_color::LIST_COLORS.contains(&color) {
            Ok(())
        } else {
            Err(ListChangeOutcome::Rejected)
        }
    }

    /// Picks the identifier, colour and position of a new list and reserves
    /// the identifier. A requested colour is kept; otherwise the least used
    /// one is chosen. Nothing leaves the worker if any step fails.
    fn plan_creation(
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

    pub(super) async fn list_change_finished(&mut self, request: u64, reconcile: bool) {
        let Some(position) = self
            .custom_lists
            .pending
            .iter()
            .position(|pending| pending.request == request)
        else {
            return;
        };
        if reconcile {
            // A local read only. It settles the request if the store already
            // shows the change; otherwise the request stays pending until the
            // events or the tick find it.
            self.refresh_custom_lists().await;
            return;
        }
        log::warn!("a list change was rejected before it was sent");
        let pending = self.custom_lists.pending.remove(position);
        self.emit_custom_lists();
        self.list_change_ended(
            pending.target,
            pending.list,
            pending.list_name,
            ListChangeOutcome::Rejected,
        );
    }

    fn list_change_ended(
        &self,
        target: ListChangeTarget,
        list: String,
        list_name: Option<String>,
        outcome: ListChangeOutcome,
    ) {
        if matches!(
            target,
            ListChangeTarget::BatchCreate { .. }
                | ListChangeTarget::CorrelatedChat { .. }
                | ListChangeTarget::Rename { batch: Some(_), .. }
        ) {
            self.report_batch_change(
                target,
                (!list.is_empty()).then_some(list),
                crate::backend::ListBatchStatus::Settled(outcome),
            );
            return;
        }
        self.emit(match target {
            ListChangeTarget::Chat { kind, id } | ListChangeTarget::BatchChat { kind, id } => {
                Event::CustomListChange {
                    kind,
                    chat: self.canonical_str(&id),
                    list,
                    list_name,
                    outcome,
                }
            }
            ListChangeTarget::Delete { .. } => Event::CustomListDeletion {
                list,
                list_name,
                outcome,
            },
            ListChangeTarget::Rename { name, .. } => Event::CustomListRename {
                list,
                list_name: list_name.unwrap_or_default(),
                name,
                outcome,
            },
            ListChangeTarget::Create { then_add, .. } => Event::CustomListCreation {
                list,
                list_name: list_name.unwrap_or_default(),
                outcome,
                chat: then_add.map(|chat| self.canonical_str(&chat)),
                added: None,
            },
            ListChangeTarget::Created { id, .. } => Event::CustomListCreation {
                list,
                list_name: list_name.unwrap_or_default(),
                outcome: ListChangeOutcome::Confirmed,
                chat: Some(self.canonical_str(&id)),
                added: Some(outcome),
            },
            ListChangeTarget::BatchCreate { .. } | ListChangeTarget::CorrelatedChat { .. } => {
                unreachable!()
            }
        });
    }

    fn batch_change_interrupted(
        &self,
        target: ListChangeTarget,
        list: Option<String>,
        dispatched: bool,
    ) {
        let status = if dispatched {
            crate::backend::ListBatchStatus::Unconfirmed
        } else {
            crate::backend::ListBatchStatus::NotAttempted
        };
        self.report_batch_change(target, list, status);
    }

    fn report_batch_change(
        &self,
        target: ListChangeTarget,
        list: Option<String>,
        status: crate::backend::ListBatchStatus,
    ) {
        use crate::backend::{ListBatchOperation, ListBatchStatus};
        match target {
            ListChangeTarget::BatchCreate { members, batch, .. } => {
                batch.report(list.clone(), ListBatchOperation::Create, status);
                for (index, chat) in members.into_iter().enumerate() {
                    batch.report(
                        list.clone(),
                        ListBatchOperation::Member {
                            index,
                            kind: ListChangeKind::AddChat,
                            chat,
                        },
                        ListBatchStatus::NotAttempted,
                    );
                }
            }
            ListChangeTarget::CorrelatedChat {
                requested,
                kind,
                index,
                batch,
                ..
            } => {
                batch.report(
                    list,
                    ListBatchOperation::Member {
                        index,
                        kind,
                        chat: requested,
                    },
                    status,
                );
            }
            ListChangeTarget::Rename {
                batch: Some(batch), ..
            } => {
                batch.report(list, ListBatchOperation::Rename, status);
            }
            _ => {}
        }
    }

    fn projected_list_change(
        &self,
        pending: &PendingListChange,
        list: Option<ProjectedList<'_>>,
    ) -> Option<ListChangeOutcome> {
        match &pending.target {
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
                let (kind, id) = pending.target.membership()?;
                let chat = self.canonical_str(id);
                let present = list
                    .members
                    .iter()
                    .any(|member| self.canonical(member) == chat);
                match kind {
                    ListChangeKind::AddChat if present => Some(ListChangeOutcome::Confirmed),
                    ListChangeKind::RemoveChat if !present => Some(ListChangeOutcome::Confirmed),
                    ListChangeKind::AddChat | ListChangeKind::RemoveChat => None,
                }
            }
        }
    }

    async fn update_custom_lists(&mut self, client: &Client, view: ChatLabelsView) -> bool {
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
            let candidate = self.projected_list_change(pending, list.map(StoredList::projected));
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
                            Some(label) => self.projected_list_change(
                                pending,
                                Some(projected_label(&view, label)),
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
                if self.projected_list_change(
                    pending,
                    label.map(|label| projected_label(&view, label)),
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

    /// Requests of an earlier session or connection are forgotten, and their
    /// late answers will be dropped.
    pub(super) fn invalidate_list_changes(&mut self) {
        let batch_follow_ups = std::mem::take(&mut self.custom_lists.batch_follow_ups);
        let follow_ups = std::mem::take(&mut self.custom_lists.follow_ups);
        let pending = std::mem::take(&mut self.custom_lists.pending);
        for follow_up in batch_follow_ups {
            if let Some(cancel) = &follow_up.pending.session_cancel {
                cancel.send_replace(true);
            }
            if let Some(dispatch) = &follow_up.pending.dispatch {
                dispatch.cancel();
            }
            self.batch_change_interrupted(
                follow_up.pending.target,
                Some(follow_up.pending.list),
                false,
            );
        }
        if (!pending.is_empty() || !follow_ups.is_empty()) && self.custom_lists.stored.is_some() {
            self.emit_custom_lists();
        }
        for pending in follow_ups
            .into_iter()
            .map(|follow_up| follow_up.pending)
            .chain(pending)
        {
            if let Some(cancel) = &pending.session_cancel {
                cancel.send_replace(true);
            }
            if !matches!(
                pending.target,
                ListChangeTarget::BatchCreate { .. }
                    | ListChangeTarget::CorrelatedChat { .. }
                    | ListChangeTarget::Rename { batch: Some(_), .. }
            ) && let Some(dispatch) = &pending.dispatch
            {
                dispatch.cancel();
            }
            if matches!(
                pending.target,
                ListChangeTarget::BatchCreate { .. }
                    | ListChangeTarget::CorrelatedChat { .. }
                    | ListChangeTarget::Rename { batch: Some(_), .. }
            ) {
                self.batch_change_interrupted(
                    pending.target,
                    (!pending.list.is_empty()).then_some(pending.list),
                    pending.dispatch.as_ref().is_none_or(|state| state.cancel()),
                );
            } else if matches!(pending.target, ListChangeTarget::Created { .. }) {
                self.list_change_ended(
                    pending.target,
                    pending.list,
                    pending.list_name,
                    ListChangeOutcome::Unavailable,
                );
            }
        }
    }

    fn apply_custom_list_view(&mut self, view: ChatLabelsView) -> bool {
        if !view.is_synced() {
            return false;
        }
        if self.store_custom_list_view(view) {
            self.emit_custom_lists();
        }
        true
    }

    fn store_custom_list_view(&mut self, view: ChatLabelsView) -> bool {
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

    pub(super) fn refresh_custom_list_alias(&self, lid: &str) {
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

    fn emit_custom_lists(&self) {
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

    pub(super) fn clear_custom_lists(&mut self) {
        self.invalidate_list_changes();
        let previous = std::mem::take(&mut self.custom_lists);
        self.custom_lists.last_request = previous.last_request;
        let was_updating = previous.recovery.was_updating();
        self.custom_lists.recovery = previous.recovery.cleared();
        #[cfg(test)]
        {
            self.custom_lists.writer = previous.writer;
            self.custom_lists.withdrawal = previous.withdrawal;
        }
        if previous.stored.is_some() {
            self.emit_custom_lists();
        }
        if was_updating {
            self.emit(Event::CustomListsUpdating(false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_chat_list::ChatListProjection;
    use whatsapp_rust::{
        TokioRuntime,
        appstate_sync::AppStateProcessor,
        store::{AppStateSyncKey, AppSyncStore, DeviceStore, SqliteDatabase, SqliteStore},
        wacore::appstate::patch_decode::{PatchList, WAPatchName},
        wacore::types::labels::{
            ChatLabel, ChatLabelMembership, ChatLabelsSyncState, ChatLabelsView,
        },
    };

    const LIST: &str = "list";
    const MEMBER: &str = "15550000001@s.whatsapp.net";

    fn custom(id: &str, name: &str) -> ChatLabel {
        let mut label = ChatLabel::new(id, name);
        label.list_type = Some(5);
        label
    }

    fn view(
        state: ChatLabelsSyncState,
        labels: &[ChatLabel],
        members: &[(&str, &str)],
    ) -> ChatLabelsView {
        ChatLabelsView::new(
            state,
            labels.to_vec(),
            members
                .iter()
                .map(|(label, chat)| ChatLabelMembership::new(*label, chat.parse().unwrap()))
                .collect(),
        )
    }

    fn lists(events: &std::sync::mpsc::Receiver<Event>) -> Vec<Option<Vec<CustomChatList>>> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::CustomLists(lists) => Some(lists),
                _ => None,
            })
            .collect()
    }

    fn list_record(index: &[u8], value: wa::SyncActionValue) -> wa::SyncdPlainTextRecord {
        let mut action = wa::SyncActionData::default();
        action.index = Some(index.to_vec());
        action.value = value.into();
        let mut record = wa::SyncdPlainTextRecord::default();
        record.key_id = Some(b"synthetic-key".to_vec());
        record.mac = Some(vec![42; 32]);
        record.value = action.into();
        record
    }

    fn list_recovery(
        version: u64,
        records: Vec<wa::SyncdPlainTextRecord>,
    ) -> wa::SyncdSnapshotRecovery {
        let mut snapshot_version = wa::SyncdVersion::default();
        snapshot_version.version = Some(version);
        let mut recovery = wa::SyncdSnapshotRecovery::default();
        recovery.collection_name = Some("regular".into());
        recovery.collection_lthash = Some(vec![0; 128]);
        recovery.version = snapshot_version.into();
        recovery.mutation_records = records;
        recovery
    }

    fn committed_list(members: &[&str]) -> wa::SyncdSnapshotRecovery {
        let mut label = wa::SyncActionValue::default();
        label.label_edit_action.get_or_insert_default().r#type =
            Some(wa::sync_action_value::label_edit_action::ListType::CUSTOM);
        label.label_edit_action.get_or_insert_default().name = Some("Saturday".into());
        let mut records = vec![list_record(br#"["label_edit","list"]"#, label)];
        for member in members {
            let mut value = wa::SyncActionValue::default();
            value
                .label_association_action
                .get_or_insert_default()
                .labeled = Some(true);
            records.push(list_record(
                format!(r#"["label_jid","list","{member}"]"#).as_bytes(),
                value,
            ));
        }
        list_recovery(1, records)
    }

    async fn provisioned_store(dir: &std::path::Path) -> SqliteStore {
        let db = SqliteDatabase::open(dir.join("session.db").to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let store = db.provision_device(1).await.unwrap();
        store
            .set_sync_key(
                b"synthetic-key",
                AppStateSyncKey {
                    key_data: vec![17; 32],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        store
    }

    async fn set_device_account(store: &SqliteStore, account: Option<&str>) {
        let mut device = store.load().await.unwrap().expect("provisioned device");
        device.pn = account.map(|account| account.parse().unwrap());
        store.save(&device).await.unwrap();
    }

    async fn offline_client(store: SqliteStore) -> Arc<Client> {
        Bot::builder()
            .with_backend(store)
            .with_transport_factory(
                super::super::transport::WebSocketTransportFactory::new().unwrap(),
            )
            .build()
            .await
            .unwrap()
            .client()
    }

    fn label_event(label: &str) -> RuntimeEvent {
        let mut action = wa::sync_action_value::LabelEditAction::default();
        action.name = Some(label.into());
        RuntimeEvent::WhatsApp(Arc::new(wa_events::Event::LabelEditUpdate(
            wa_events::LabelEditUpdate::builder()
                .label_id(LIST.into())
                .timestamp(whatsapp_rust::wacore::time::now_utc())
                .action(Box::new(action))
                .from_full_sync(false)
                .build(),
        )))
    }

    const ARCHIVE_ACCOUNT: &str = "15550001111@s.whatsapp.net";
    const OTHER_ACCOUNT: &str = "15550002222@s.whatsapp.net";

    async fn offline_startup_catalog(
        device_account: Option<&str>,
    ) -> Vec<Option<Vec<CustomChatList>>> {
        let fixture = tempfile::tempdir().unwrap();
        let store = provisioned_store(fixture.path()).await;
        set_device_account(&store, device_account).await;
        let processor = AppStateProcessor::new(Arc::new(store.clone()), Arc::new(TokioRuntime));
        processor
            .apply_snapshot_recovery(committed_list(&[MEMBER]), "regular", &|| true)
            .await
            .unwrap();

        let client = offline_client(store).await;
        assert_eq!(
            client.pn().as_ref().map(Jid::to_non_ad_string).as_deref(),
            device_account
        );
        assert!(client.lid().is_none());
        assert!(client.labels().view().await.unwrap().is_synced());

        let (mut worker, events, _, _) = super::super::tests::worker();
        worker.dirs = AppDirs::under(fixture.path());
        worker.archive.set_meta("me_pn", ARCHIVE_ACCOUNT).unwrap();
        worker.load_state();
        worker.set_status(LinkStatus::Connecting);
        worker.client = Some(client.clone());
        worker.custom_lists.client = Some(client);
        worker.refresh_custom_lists().await;
        lists(&events)
    }

    #[tokio::test]
    async fn offline_startup_does_not_publish_another_accounts_synced_catalog() {
        let published = offline_startup_catalog(Some(OTHER_ACCOUNT)).await;
        assert!(
            published.iter().all(Option::is_none),
            "a synced SDK catalog for account B was published against archive A before Connected"
        );
    }

    #[tokio::test]
    async fn offline_startup_does_not_publish_a_synced_catalog_without_device_identity() {
        let published = offline_startup_catalog(None).await;
        assert!(
            published.iter().all(Option::is_none),
            "a synced SDK catalog was published without a persisted device identity"
        );
    }

    #[tokio::test]
    async fn offline_startup_publishes_a_synced_catalog_with_matching_persisted_identity() {
        let published = offline_startup_catalog(Some(ARCHIVE_ACCOUNT)).await;
        assert!(matches!(
            published.as_slice(),
            [Some(catalog)] if matches!(
                catalog.as_slice(),
                [list] if list.id == LIST
                    && list.name.as_deref() == Some("Saturday")
                    && list.members.len() == 1
                    && list.members.contains(MEMBER)
            )
        ));
    }

    #[tokio::test]
    async fn unknown_and_partial_label_state_is_never_shown_as_empty() {
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        worker.apply_custom_list_view(ChatLabelsView::uninitialized());
        worker.apply_custom_list_view(view(ChatLabelsSyncState::Partial { version: 3 }, &[], &[]));
        assert!(lists(&events).is_empty());
        assert!(worker.custom_lists.stored.is_none());

        worker.apply_custom_list_view(view(ChatLabelsSyncState::Synced { version: 0 }, &[], &[]));
        assert!(matches!(lists(&events).as_slice(), [Some(lists)] if lists.is_empty()));
    }

    #[tokio::test]
    async fn an_unsynced_view_keeps_the_last_confirmed_lists() {
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        let label = custom(LIST, "Saturday");
        worker.apply_custom_list_view(view(
            ChatLabelsSyncState::Synced { version: 4 },
            std::slice::from_ref(&label),
            &[(LIST, MEMBER)],
        ));
        assert_eq!(lists(&events).len(), 1);

        for state in [
            ChatLabelsSyncState::Uninitialized,
            ChatLabelsSyncState::Partial { version: 5 },
        ] {
            worker.apply_custom_list_view(view(state, &[], &[]));
        }
        assert!(lists(&events).is_empty());
        assert_eq!(worker.custom_lists.stored.as_ref().map(Vec::len), Some(1));

        worker.apply_custom_list_view(view(
            ChatLabelsSyncState::Synced { version: 4 },
            std::slice::from_ref(&label),
            &[(LIST, MEMBER)],
        ));
        assert!(lists(&events).is_empty());
    }

    #[tokio::test]
    async fn list_members_follow_the_chat_identity_and_unnamed_lists_stay_unnamed() {
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        worker.learn_lid("101", "15550000001");
        worker.apply_custom_list_view(view(
            ChatLabelsSyncState::Synced { version: 2 },
            &[custom(LIST, "")],
            &[(LIST, "101@lid")],
        ));
        let lists = lists(&events).pop().flatten().unwrap();
        assert_eq!(lists[0].name, None);
        assert!(lists[0].members.contains(MEMBER));
    }

    #[tokio::test]
    async fn sdk_sorted_catalogue_reaches_worker_without_name_or_id_resorting() {
        use whatsapp_rust::wacore::{
            appstate::hash::HashState, types::labels::build_chat_labels_view,
        };

        let labels = [
            ("1a", "Alpha", Some(1)),
            ("9", "First", None),
            ("10", "Beta", Some(1)),
            ("2", "Zulu", Some(1)),
            ("7", "Middle", Some(-1)),
        ]
        .into_iter()
        .map(|(id, name, order)| {
            let mut label = custom(id, name);
            label.order_index = order;
            label
        })
        .collect();
        let state = HashState {
            version: 7,
            bootstrapped: true,
            ..Default::default()
        };
        let view = build_chat_labels_view(Some(&state), Some((7, true)), labels, vec![]);
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        worker.apply_custom_list_view(view);
        let lists = lists(&events).pop().flatten().unwrap();
        assert_eq!(
            lists
                .iter()
                .map(|list| list.id.as_str())
                .collect::<Vec<_>>(),
            ["7", "2", "10", "1a", "9"]
        );
        assert_eq!(
            lists
                .iter()
                .map(|list| list.name.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("Middle"),
                Some("Zulu"),
                Some("Beta"),
                Some("Alpha"),
                Some("First")
            ]
        );
    }

    #[tokio::test]
    async fn catalog_emits_raw_colors_in_sdk_view_order() {
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        let labels = [(1, Some(9)), (2, None), (3, Some(0)), (4, Some(99))]
            .into_iter()
            .map(|(index, color)| {
                let mut label = custom(&index.to_string(), "Synthetic");
                label.order_index = Some(index);
                label.color = color;
                label
            })
            .collect::<Vec<_>>();
        worker.apply_custom_list_view(view(
            ChatLabelsSyncState::Synced { version: 2 },
            &labels,
            &[],
        ));
        let lists = lists(&events).pop().flatten().unwrap();
        assert_eq!(
            lists
                .iter()
                .map(|list| list.id.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "3", "4"]
        );
        for (list, expected) in lists.iter().zip(["Some(9)", "None", "Some(0)", "Some(99)"]) {
            assert!(
                format!("{list:?}").contains(&format!("color: {expected}")),
                "raw color {expected} missing from {list:?}"
            );
        }
    }

    #[tokio::test]
    async fn official_label_events_reread_the_committed_projection_and_filter_canonical_chats() {
        let fixture = tempfile::tempdir().unwrap();
        let store = provisioned_store(fixture.path()).await;
        set_device_account(&store, Some(ARCHIVE_ACCOUNT)).await;
        let processor = AppStateProcessor::new(Arc::new(store.clone()), Arc::new(TokioRuntime));
        let (mut worker, events, mut inbox, _) = super::super::tests::worker();
        let wa_sender = worker.wa_sender.clone();
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(60),
            Duration::from_secs(60),
        );
        worker.learn_lid("101", "15550000001");
        worker.custom_lists.client = Some(offline_client(store.clone()).await);
        assert!(!worker.refresh_custom_lists().await);
        assert!(lists(&events).is_empty());

        processor
            .process_patch_list(
                PatchList {
                    name: WAPatchName::Regular,
                    has_more_patches: false,
                    patches: Vec::new(),
                    snapshot: None,
                    snapshot_ref: None,
                    error: None,
                },
                true,
            )
            .await
            .unwrap();
        assert!(
            lists(&events).is_empty(),
            "a commit alone gives the worker no signal"
        );
        wa_sender.send(label_event("Saturday")).unwrap();
        assert!(worker.turn(&mut inbox, &mut tick).await);
        assert!(matches!(lists(&events).as_slice(), [Some(lists)] if lists.is_empty()));

        processor
            .apply_snapshot_recovery(committed_list(&["101@lid"]), "regular", &|| true)
            .await
            .unwrap();
        wa_sender.send(label_event("Saturday")).unwrap();
        assert!(worker.turn(&mut inbox, &mut tick).await);
        let catalog = lists(&events).pop().flatten().unwrap();

        let mut projection = ChatListProjection::default();
        projection.replace_snapshot([
            Chat::new(MEMBER.into(), "Member".into()),
            Chat::new("15550000002@s.whatsapp.net".into(), "Other".into()),
        ]);
        projection.set_list_members(Some(catalog[0].members.clone()));
        assert_eq!(
            projection
                .visible()
                .map(|chat| chat.id.as_str())
                .collect::<Vec<_>>(),
            [MEMBER]
        );

        processor
            .apply_snapshot_recovery(list_recovery(2, Vec::new()), "regular", &|| true)
            .await
            .unwrap();
        wa_sender
            .send(RuntimeEvent::WhatsApp(Arc::new(
                wa_events::Event::OfflineSyncCompleted(
                    wa_events::OfflineSyncCompleted::builder().count(0).build(),
                ),
            )))
            .unwrap();
        assert!(worker.turn(&mut inbox, &mut tick).await);
        assert!(matches!(lists(&events).as_slice(), [Some(lists)] if lists.is_empty()));
    }

    #[tokio::test]
    async fn connecting_without_a_baseline_leaves_the_catalog_unknown() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        fixture
            .worker
            .wa_sender
            .send(RuntimeEvent::WhatsApp(Arc::new(
                wa_events::Event::Connected(wa_events::Connected::builder().build()),
            )))
            .unwrap();
        for _ in 0..8 {
            assert!(
                fixture
                    .worker
                    .turn(&mut fixture.inbox, &mut fixture.tick)
                    .await
            );
            if matches!(fixture.worker.status, LinkStatus::Connected) {
                break;
            }
        }
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        assert!(fixture.published().is_empty());
        assert!(fixture.worker.custom_lists.stored.is_none());
    }

    #[tokio::test]
    async fn logout_forgets_the_catalog_and_the_client() {
        let fixture = tempfile::tempdir().unwrap();
        let store = provisioned_store(fixture.path()).await;
        let (mut worker, events, _inbox, _) = super::super::tests::worker();
        worker.custom_lists.client = Some(offline_client(store).await);
        worker.apply_custom_list_view(view(ChatLabelsSyncState::Synced { version: 1 }, &[], &[]));
        worker.clear_custom_lists();
        assert!(matches!(lists(&events).as_slice(), [Some(_), None]));
        assert!(worker.custom_lists.client.is_none());
        assert!(!worker.refresh_custom_lists().await);
        assert!(lists(&events).is_empty());
    }

    // The tests below drive `Worker::turn` with an injected interval, so each
    // turn is one worker tick and no wall-clock or SDK event decides the
    // outcome. They fix the contract of the bounded local reread: the
    // projection is reread from the local SQLite store on the worker's own
    // tick, so a tick count, never `Instant::now`, sets the cadence. The
    // reread covers the commits the SDK never signals, such as a snapshot
    // that removes every list.
    //
    // The two `silent_*` tests were the RED regressions. The others guard an
    // implementation that clears on an unsynced view, reads before the
    // account is validated or keeps reading after logout. No path asks the
    // server for a rebuild, so a tick can only read the local store.

    /// Upper bound, in worker ticks, for the reread to notice a commit. At the
    /// production five second tick it is one minute.
    const REREAD_TICKS: usize = 12;

    struct Fixture {
        dir: tempfile::TempDir,
        processor: AppStateProcessor,
        client: Arc<Client>,
        worker: Worker,
        events: std::sync::mpsc::Receiver<Event>,
        inbox: mpsc::UnboundedReceiver<Command>,
        tick: tokio::time::Interval,
    }

    impl Fixture {
        async fn new(device_account: &str, baseline: Option<&[&str]>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = provisioned_store(dir.path()).await;
            set_device_account(&store, Some(device_account)).await;
            let processor = AppStateProcessor::new(Arc::new(store.clone()), Arc::new(TokioRuntime));
            if let Some(members) = baseline {
                processor
                    .apply_snapshot_recovery(committed_list(members), "regular", &|| true)
                    .await
                    .unwrap();
            }
            let client = offline_client(store).await;
            let (mut worker, events, inbox, _) = super::super::tests::worker();
            worker.dirs = AppDirs::under(&dir.path().join("app"));
            worker.dirs.ensure().unwrap();
            worker.offline_fixture = true;
            worker.archive.set_meta("me_pn", ARCHIVE_ACCOUNT).unwrap();
            worker.load_state();
            let mut fixture = Self {
                dir,
                processor,
                client,
                worker,
                events,
                inbox,
                tick: tokio::time::interval_at(
                    tokio::time::Instant::now() + Duration::from_millis(1),
                    Duration::from_millis(1),
                ),
            };
            fixture.start_bot_like_the_worker();
            fixture
        }

        /// What `start_bot` leaves behind: a client, no identity check yet.
        fn start_bot_like_the_worker(&mut self) {
            self.worker.client = Some(self.client.clone());
            self.worker.custom_lists.client = Some(self.client.clone());
            self.worker.set_status(LinkStatus::Connecting);
        }

        async fn turns(&mut self, count: usize) {
            for _ in 0..count {
                assert!(self.worker.turn(&mut self.inbox, &mut self.tick).await);
            }
        }

        /// Delivers `Connected` and waits until the worker has judged it.
        async fn connect(&mut self) {
            self.worker
                .wa_sender
                .send(RuntimeEvent::WhatsApp(Arc::new(
                    wa_events::Event::Connected(wa_events::Connected::builder().build()),
                )))
                .unwrap();
            for _ in 0..8 {
                assert!(self.worker.turn(&mut self.inbox, &mut self.tick).await);
                if !matches!(self.worker.status, LinkStatus::Connecting) {
                    break;
                }
            }
        }

        fn published(&self) -> Vec<Option<Vec<CustomChatList>>> {
            lists(&self.events)
        }

        /// Rewrites the SDK's label state behind its back, as a half-synced
        /// store looks on disk. Never touches message or contact data.
        fn rewrite_label_state(&self, assignment: &str) {
            let connection =
                rusqlite::Connection::open(self.dir.path().join("session.db")).unwrap();
            connection.busy_timeout(Duration::from_secs(5)).unwrap();
            let changed = connection
                .execute(
                    &format!("UPDATE app_state_versions SET {assignment} WHERE name = 'regular'"),
                    [],
                )
                .unwrap();
            assert_eq!(changed, 1);
        }

        async fn commit_empty_snapshot(&self, version: u64) {
            self.processor
                .apply_snapshot_recovery(list_recovery(version, Vec::new()), "regular", &|| true)
                .await
                .unwrap();
            let view = self.client.labels().view().await.unwrap();
            assert!(view.is_synced() && view.labels.is_empty());
        }
    }

    #[tokio::test]
    async fn editing_members_dispatches_every_requested_change() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(
            &[&SATURDAY],
            &fake,
            &["111@s.whatsapp.net", "222@s.whatsapp.net"],
        )
        .await;
        fixture
            .worker
            .handle_command(Command::EditListMembers {
                list: SATURDAY.id.into(),
                list_name: SATURDAY.name.into(),
                add: vec!["111@s.whatsapp.net".into(), "222@s.whatsapp.net".into()],
                remove: vec![],
            })
            .await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while fake.calls().len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(fake.calls().len(), 2);
    }

    #[tokio::test]
    async fn editing_members_reports_an_invalid_chat_without_confirming_the_other() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &["111@s.whatsapp.net"]).await;
        fixture
            .worker
            .handle_command(Command::EditListMembers {
                list: SATURDAY.id.into(),
                list_name: SATURDAY.name.into(),
                add: vec!["111@s.whatsapp.net".into(), "222@s.whatsapp.net".into()],
                remove: vec![],
            })
            .await;
        let events = told(&fixture.events);
        assert_eq!(
            additions(&events),
            vec![(
                "222@s.whatsapp.net",
                SATURDAY.id,
                ListChangeOutcome::Unavailable
            )]
        );
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    }

    #[tokio::test]
    async fn batch_creation_rejection_reports_every_operation_with_correlation() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 42,
                name: String::new(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|result| result.batch_id == 42));
    }

    #[tokio::test]
    async fn regression_clear_reports_inflight_batch() {
        use crate::backend::ListBatchStatus;
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 100,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation dispatched", |_| {
                !fake.labels.lock().unwrap().is_empty()
            })
            .await;
        fixture.worker.clear_custom_lists();
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].status, ListBatchStatus::Unconfirmed);
        assert_eq!(results[1].status, ListBatchStatus::NotAttempted);
    }

    #[tokio::test]
    async fn regression_lost_guard_after_batch_send_is_unconfirmed() {
        use crate::backend::ListBatchStatus;
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 101,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        fixture.worker.read_custom_lists().await;
        fixture
            .turns_until("member dispatched", |_| !fake.calls().is_empty())
            .await;
        assert!(rx.try_recv().is_ok());
        fake.scope_withdrawal.notify();
        fixture.worker.read_custom_lists().await;
        let result = rx.try_recv().unwrap();
        assert_eq!(result.status, ListBatchStatus::Unconfirmed);
    }

    #[tokio::test]
    async fn regression_definition_changed_after_member_send_is_unconfirmed() {
        use crate::backend::ListBatchStatus;
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 103,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        fixture.worker.read_custom_lists().await;
        fixture
            .turns_until("member dispatched", |_| !fake.calls().is_empty())
            .await;
        assert!(rx.try_recv().is_ok());
        let changed = ListSpec {
            name: "Changed",
            ..created
        };
        fixture.commit_catalog(3, &[&SATURDAY, &changed]).await;
        fixture.worker.read_custom_lists().await;
        assert_eq!(rx.try_recv().unwrap().status, ListBatchStatus::Unconfirmed);
    }

    #[tokio::test]
    async fn regression_cancel_sdk_lock_waiter_before_it_can_send() {
        assert_sdk_lock_waiter_cancelled(false).await;
    }

    #[tokio::test]
    async fn regression_shutdown_cancels_sdk_lock_waiter() {
        assert_sdk_lock_waiter_cancelled(true).await;
    }

    #[tokio::test]
    async fn regression_external_confirmation_cancels_serialized_waiters_before_account_change() {
        struct OnDrop(mpsc::UnboundedSender<()>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }

        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT, NEW_GROUP]).await;
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let held_lock = lock.lock().await;
        let writer_lock = lock.clone();
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
        let (dropped_tx, mut dropped_rx) = mpsc::unbounded_channel();
        let delegate = fake.sender();
        fixture.worker.custom_lists.writer = Some(Arc::new(move |client, write| {
            if !matches!(write, ListWrite::AddChat { .. }) {
                return delegate(client, write);
            }
            let lock = writer_lock.clone();
            let entered = entered_tx.clone();
            let dropped = dropped_tx.clone();
            let delegate = delegate.clone();
            Box::pin(async move {
                let _on_drop = OnDrop(dropped);
                let _ = entered.send(());
                let _lock = lock.lock().await;
                delegate(client, write).await
            })
        }));
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 105,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        fixture.worker.read_custom_lists().await;
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
                .await
                .unwrap()
                .unwrap();
        }
        assert!(fake.calls().is_empty());
        let externally_confirmed = ListSpec {
            members: &[NEW_CHAT, NEW_GROUP],
            ..created
        };
        fixture
            .commit_catalog(3, &[&SATURDAY, &externally_confirmed])
            .await;
        fixture.worker.read_custom_lists().await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|result| result.status
            == crate::backend::ListBatchStatus::Settled(ListChangeOutcome::Confirmed)));
        fixture
            .worker
            .handle_command(Command::ForgetPendingListChanges)
            .await;
        drop(held_lock);
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(5), dropped_rx.recv())
                .await
                .unwrap()
                .unwrap();
        }
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn regression_sdk_serializes_independent_member_writes() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT, NEW_GROUP]).await;
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let writer_release = release.clone();
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
        let (acquired_tx, mut acquired_rx) = mpsc::unbounded_channel();
        let delegate = fake.sender();
        fixture.worker.custom_lists.writer = Some(Arc::new(move |client, write| {
            if !matches!(write, ListWrite::AddChat { .. }) {
                return delegate(client, write);
            }
            let lock = lock.clone();
            let release = writer_release.clone();
            let entered = entered_tx.clone();
            let acquired = acquired_tx.clone();
            let delegate = delegate.clone();
            Box::pin(async move {
                let _ = entered.send(());
                let _guard = lock.lock().await;
                let _ = acquired.send(());
                let permit = release.acquire().await.unwrap();
                permit.forget();
                delegate(client, write).await
            })
        }));
        let (tx, _rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 107,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        fixture.worker.read_custom_lists().await;
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
                .await
                .unwrap()
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), acquired_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(acquired_rx.try_recv().is_err());
        assert!(fake.calls().is_empty());
        release.add_permits(1);
        tokio::time::timeout(Duration::from_secs(5), acquired_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fake.calls().len(), 1);
        release.add_permits(1);
        fixture
            .turns_until("both serialized writes complete", |_| {
                fake.calls().len() == 2
            })
            .await;
    }

    #[tokio::test]
    async fn regression_direct_batch_edit_missing_or_immutable_after_send_is_unconfirmed() {
        use crate::backend::ListBatchStatus;
        for missing in [true, false] {
            let fake = FakeWriter::held();
            let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
            let (tx, mut rx) = mpsc::unbounded_channel();
            fixture
                .worker
                .handle_command(Command::EditListMembersBatch {
                    batch_id: 106,
                    list: LIST.into(),
                    list_name: "Saturday".into(),
                    add: vec![NEW_CHAT.into()],
                    remove: vec![],
                    results: tx,
                })
                .await;
            fixture
                .turns_until("member sent", |_| !fake.calls().is_empty())
                .await;
            let immutable = ListSpec {
                immutable: true,
                ..SATURDAY
            };
            if missing {
                fixture.commit_catalog(2, &[]).await;
            } else {
                fixture.commit_catalog(2, &[&immutable]).await;
            }
            fixture.worker.read_custom_lists().await;
            assert_eq!(rx.try_recv().unwrap().status, ListBatchStatus::Unconfirmed);
            fake.release();
        }
    }

    async fn assert_sdk_lock_waiter_cancelled(shutdown: bool) {
        struct OnDrop(mpsc::UnboundedSender<()>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let locked = lock.lock().await;
        let writer_lock = lock.clone();
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
        let (dropped_tx, mut dropped_rx) = mpsc::unbounded_channel();
        let delegate = fake.sender();
        fixture.worker.custom_lists.writer = Some(Arc::new(move |client, write| {
            if !matches!(write, ListWrite::AddChat { .. }) {
                return delegate(client, write);
            }
            let lock = writer_lock.clone();
            let entered = entered_tx.clone();
            let dropped = dropped_tx.clone();
            let delegate = delegate.clone();
            Box::pin(async move {
                let _drop = OnDrop(dropped);
                let _ = entered.send(());
                let _guard = lock.lock().await;
                delegate(client, write).await
            })
        }));
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 104,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        fixture.worker.read_custom_lists().await;
        tokio::time::timeout(Duration::from_secs(5), entered_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if shutdown {
            fixture.worker.finish_shutdown().await;
        } else {
            fixture
                .worker
                .handle_command(Command::ForgetPendingListChanges)
                .await;
        }
        let _ = rx.try_recv().unwrap();
        assert_eq!(
            rx.try_recv().unwrap().status,
            crate::backend::ListBatchStatus::Unconfirmed
        );
        tokio::time::timeout(Duration::from_secs(1), dropped_rx.recv())
            .await
            .expect("SDK waiter was not cancelled")
            .unwrap();
        drop(locked);
        assert!(fake.calls().is_empty());
    }

    async fn regression_held_creation_fixture() -> (
        Fixture,
        FakeWriter,
        mpsc::UnboundedReceiver<crate::backend::ListBatchResult>,
    ) {
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT, NEW_GROUP]).await;
        let (tx, rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 102,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        fake.release();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        let view = fixture.client.labels().view().await.unwrap();
        assert!(
            fixture
                .worker
                .update_custom_lists(&fixture.client, view)
                .await
        );
        (fixture, fake, rx)
    }

    #[tokio::test]
    async fn regression_blocked_member_does_not_block_independent_member() {
        let (mut fixture, fake, _rx) = regression_held_creation_fixture().await;
        fixture.worker.start_follow_ups().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while fake.calls().len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("independent member was blocked by the first write");
        assert_eq!(fake.calls().len(), 2);
        fake.release();
        fake.release();
    }

    #[tokio::test]
    async fn regression_account_switch_does_not_send_unstarted_follow_up() {
        use crate::backend::ListBatchStatus;
        let (mut fixture, fake, mut rx) = regression_held_creation_fixture().await;
        let mut first = fixture
            .worker
            .custom_lists
            .batch_follow_ups
            .pop_front()
            .unwrap();
        fixture
            .worker
            .prepare_batch_follow_up(&mut first)
            .await
            .unwrap();
        fixture.worker.custom_lists.pending.push(first.pending);
        tokio::time::timeout(Duration::from_secs(5), async {
            while fake.calls().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut second = fixture
            .worker
            .custom_lists
            .batch_follow_ups
            .pop_front()
            .unwrap();
        fixture
            .worker
            .prepare_batch_follow_up(&mut second)
            .await
            .unwrap();
        let second_finished = Arc::downgrade(second.pending.dispatch.as_ref().unwrap());
        fixture.worker.custom_lists.pending.push(second.pending);
        fixture
            .worker
            .handle_command(Command::ForgetPendingListChanges)
            .await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 3);
        assert_eq!(
            results
                .iter()
                .filter(|result| result.status == ListBatchStatus::Unconfirmed)
                .count(),
            1
        );
        assert_eq!(
            results
                .iter()
                .filter(|result| result.status == ListBatchStatus::NotAttempted)
                .count(),
            1
        );
        fake.release();
        tokio::time::timeout(Duration::from_secs(5), async {
            while second_finished.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("cancelled continuation did not finish");
        assert_eq!(fake.calls().len(), 1);
    }

    #[tokio::test]
    async fn batch_creation_confirms_each_member_only_after_projection() {
        use crate::backend::{ListBatchOperation, ListBatchStatus};
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT, NEW_GROUP]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 17,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        assert!(rx.try_recv().is_err());
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        fixture.worker.read_custom_lists().await;
        fixture
            .turns_until("member writes sent", |_| fake.calls().len() == 2)
            .await;
        let creation = rx.try_recv().unwrap();
        assert_eq!(creation.batch_id, 17);
        assert_eq!(creation.operation, ListBatchOperation::Create);
        assert_eq!(
            creation.status,
            ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
        );
        assert!(rx.try_recv().is_err());
        let filled = ListSpec {
            members: &[NEW_CHAT, NEW_GROUP],
            ..created
        };
        fixture.commit_catalog(3, &[&SATURDAY, &filled]).await;
        fixture.worker.read_custom_lists().await;
        let outcomes: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes.iter().all(|result| result.batch_id == 17
            && result.list.as_deref() == Some(label.id.as_str())
            && result.status == ListBatchStatus::Settled(ListChangeOutcome::Confirmed)));
    }

    #[tokio::test]
    async fn batch_creation_reports_partial_failure_without_confirming_pending_member() {
        use crate::backend::{ListBatchOperation, ListBatchStatus};
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 18,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        fixture.worker.read_custom_lists().await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].operation, ListBatchOperation::Create);
        assert_eq!(
            results[1].operation,
            ListBatchOperation::Member {
                index: 1,
                kind: ListChangeKind::AddChat,
                chat: NEW_GROUP.into()
            }
        );
        assert_eq!(
            results[1].status,
            ListBatchStatus::Settled(ListChangeOutcome::Unavailable)
        );
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    }

    #[tokio::test]
    async fn account_change_reports_unconfirmed_creation_and_unattempted_members() {
        use crate::backend::{ListBatchOperation, ListBatchStatus};
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT, NEW_GROUP]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 19,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        fixture
            .worker
            .handle_command(Command::ForgetPendingListChanges)
            .await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].operation, ListBatchOperation::Create);
        assert_eq!(results[0].status, ListBatchStatus::Unconfirmed);
        assert!(
            results[1..]
                .iter()
                .all(|result| result.batch_id == 19
                    && result.status == ListBatchStatus::NotAttempted)
        );
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn changed_definition_prevents_queued_creation_members_from_being_sent() {
        use crate::backend::ListBatchStatus;
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 20,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        let view = fixture.client.labels().view().await.unwrap();
        assert!(
            fixture
                .worker
                .update_custom_lists(&fixture.client, view)
                .await
        );
        assert_eq!(fixture.worker.custom_lists.batch_follow_ups.len(), 1);
        let changed = ListSpec {
            name: "Changed elsewhere",
            ..created
        };
        fixture.commit_catalog(3, &[&SATURDAY, &changed]).await;
        fixture.worker.start_follow_ups().await;
        let outcomes: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(outcomes.len(), 2);
        assert_eq!(
            outcomes[1].status,
            ListBatchStatus::Settled(ListChangeOutcome::Unavailable)
        );
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn account_change_discards_queued_creation_members() {
        use crate::backend::ListBatchStatus;
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT, NEW_GROUP]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 22,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into(), NEW_GROUP.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        let view = fixture.client.labels().view().await.unwrap();
        assert!(
            fixture
                .worker
                .update_custom_lists(&fixture.client, view)
                .await
        );
        fixture
            .worker
            .handle_command(Command::ForgetPendingListChanges)
            .await;
        fixture.worker.start_follow_ups().await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 3);
        assert_eq!(
            results[0].status,
            ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
        );
        assert!(
            results[1..]
                .iter()
                .all(|result| result.batch_id == 22
                    && result.status == ListBatchStatus::NotAttempted)
        );
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn batch_creation_never_moves_a_continuation_to_a_replacement_guard() {
        use crate::backend::ListBatchStatus;
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::CreateListBatch {
                batch_id: 23,
                name: "Sunday".into(),
                color: None,
                members: vec![NEW_CHAT.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("creation sent", |_| !fake.labels.lock().unwrap().is_empty())
            .await;
        let label = fake.labels.lock().unwrap()[0].clone();
        let created = ListSpec {
            id: &label.id,
            name: &label.name,
            color: label.color,
            order: label.order_index,
            members: &[],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&SATURDAY, &created]).await;
        let view = fixture.client.labels().view().await.unwrap();
        assert!(
            fixture
                .worker
                .update_custom_lists(&fixture.client, view)
                .await
        );
        let replacement = whatsapp_rust::wacore::runtime::ShutdownNotifier::new();
        fake.scope_withdrawal.notify();
        fixture.worker.custom_lists.withdrawal = Some(replacement.subscribe());
        fixture.worker.start_follow_ups().await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[1].status,
            ListBatchStatus::Settled(ListChangeOutcome::Unavailable)
        );
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn correlated_edit_reports_each_kind_and_index() {
        use crate::backend::{ListBatchOperation, ListBatchStatus};
        let fake = FakeWriter::accepting();
        let existing = ListSpec {
            members: &[MEMBER],
            ..SATURDAY
        };
        let mut fixture = Fixture::with_catalog(&[&existing], &fake, &[NEW_CHAT, MEMBER]).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        fixture
            .worker
            .handle_command(Command::EditListMembersBatch {
                batch_id: 21,
                list: LIST.into(),
                list_name: "Saturday".into(),
                add: vec![NEW_CHAT.into()],
                remove: vec![MEMBER.into()],
                results: tx,
            })
            .await;
        fixture
            .turns_until("both edits sent", |_| fake.calls().len() == 2)
            .await;
        assert!(rx.try_recv().is_err());
        let updated = ListSpec {
            members: &[NEW_CHAT],
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&updated]).await;
        fixture.worker.read_custom_lists().await;
        let results: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|result| result.batch_id == 21
            && result.list.as_deref() == Some(LIST)
            && result.status == ListBatchStatus::Settled(ListChangeOutcome::Confirmed)));
        assert!(results.iter().any(|result| result.operation
            == ListBatchOperation::Member {
                index: 0,
                kind: ListChangeKind::AddChat,
                chat: NEW_CHAT.into()
            }));
        assert!(results.iter().any(|result| result.operation
            == ListBatchOperation::Member {
                index: 0,
                kind: ListChangeKind::RemoveChat,
                chat: MEMBER.into()
            }));
    }

    fn is_empty_catalog(published: &[Option<Vec<CustomChatList>>]) -> bool {
        matches!(published, [Some(catalog)] if catalog.is_empty())
    }

    #[tokio::test]
    async fn silent_empty_synced_commit_replaces_the_catalog_on_the_tick_without_an_sdk_event() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(matches!(
            fixture.published().as_slice(),
            [Some(catalog)] if catalog.len() == 1
        ));
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));

        fixture.commit_empty_snapshot(2).await;
        assert!(
            fixture.published().is_empty(),
            "a commit alone gives the worker no signal"
        );
        fixture.turns(REREAD_TICKS).await;
        let published = fixture.published();
        assert!(
            is_empty_catalog(&published),
            "the tick did not converge on the confirmed empty catalogue within {REREAD_TICKS} ticks"
        );
    }

    #[tokio::test]
    async fn silent_first_empty_synced_commit_replaces_the_unknown_catalog_on_the_tick() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        fixture.connect().await;
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        assert!(fixture.published().is_empty());

        fixture.commit_empty_snapshot(1).await;
        fixture.turns(REREAD_TICKS).await;
        let published = fixture.published();
        assert!(
            is_empty_catalog(&published),
            "the unknown catalogue stayed unknown after a synced empty commit"
        );
    }

    #[tokio::test]
    async fn partial_label_state_keeps_the_catalog_across_ticks() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(!fixture.published().is_empty());

        fixture.rewrite_label_state("label_flags = label_flags & ~1");
        let view = fixture.client.labels().view().await.unwrap();
        assert!(matches!(
            view.sync_state,
            ChatLabelsSyncState::Partial { .. }
        ));
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a partial projection neither clears the catalogue nor shows it as empty"
        );
        assert!(fixture.worker.custom_lists.stored.is_some());
    }

    #[tokio::test]
    async fn uninitialized_label_state_keeps_the_catalog_across_ticks() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(!fixture.published().is_empty());

        fixture.rewrite_label_state("label_flags = NULL, label_version = NULL");
        let view = fixture.client.labels().view().await.unwrap();
        assert!(matches!(
            view.sync_state,
            ChatLabelsSyncState::Uninitialized
        ));
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "an uninitialized projection neither clears the catalogue nor shows it as empty"
        );
        assert!(fixture.worker.custom_lists.stored.is_some());
    }

    #[tokio::test]
    async fn ticks_do_not_read_the_projection_before_the_account_is_validated() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        assert!(matches!(fixture.worker.status, LinkStatus::Connecting));
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a synced catalogue was published before Connected validated the account"
        );

        fixture.commit_empty_snapshot(2).await;
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(fixture.published().is_empty());
    }

    #[tokio::test]
    async fn ticks_stop_reading_after_logout_even_when_the_account_was_validated() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        fixture.published();

        fixture.worker.on_logged_out().await;
        assert!(matches!(fixture.published().as_slice(), [None]));

        fixture.start_bot_like_the_worker();
        fixture.commit_empty_snapshot(2).await;
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a tick read the projection after logout, before the new session was validated"
        );
    }

    #[tokio::test]
    async fn ticks_stop_reading_when_connected_proves_another_account() {
        let mut fixture = Fixture::new(OTHER_ACCOUNT, Some(&[MEMBER])).await;
        fixture.connect().await;
        assert!(matches!(
            fixture.worker.status,
            LinkStatus::LoggedOut | LinkStatus::Failed(_)
        ));
        assert!(fixture.published().iter().all(Option::is_none));

        fixture.start_bot_like_the_worker();
        fixture.commit_empty_snapshot(2).await;
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(
            fixture.published().is_empty(),
            "a tick published the catalogue of another account"
        );
    }

    // Adding a chat to a list. Each test drives `Worker::turn` against a real
    // temporary SQLite device store. A fake sender replaces the SDK call, so
    // no frame ever leaves the process, and the committed projection is written
    // through the SDK's own snapshot processor.

    const NEW_CHAT: &str = "15550000002@s.whatsapp.net";
    const NEW_GROUP: &str = "120363000000000001@g.us";
    const OTHER_LIST: &str = "other";

    struct ListSpec<'a> {
        id: &'a str,
        name: &'a str,
        custom: bool,
        immutable: bool,
        members: &'a [&'a str],
        color: Option<i32>,
        order: Option<i32>,
    }

    const SATURDAY: ListSpec<'static> = ListSpec {
        id: LIST,
        name: "Saturday",
        custom: true,
        immutable: false,
        members: &[MEMBER],
        color: None,
        order: None,
    };

    fn catalog_recovery(version: u64, specs: &[&ListSpec<'_>]) -> wa::SyncdSnapshotRecovery {
        let mut records = Vec::new();
        for spec in specs {
            let mut label = wa::SyncActionValue::default();
            let edit = label.label_edit_action.get_or_insert_default();
            edit.r#type = Some(if spec.custom {
                wa::sync_action_value::label_edit_action::ListType::CUSTOM
            } else {
                wa::sync_action_value::label_edit_action::ListType::FAVORITES
            });
            edit.name = Some(spec.name.into());
            edit.is_immutable = Some(spec.immutable);
            edit.color = spec.color;
            edit.order_index = spec.order;
            records.push(list_record(
                format!(r#"["label_edit","{}"]"#, spec.id).as_bytes(),
                label,
            ));
            for member in spec.members {
                let mut value = wa::SyncActionValue::default();
                value
                    .label_association_action
                    .get_or_insert_default()
                    .labeled = Some(true);
                records.push(list_record(
                    format!(r#"["label_jid","{}","{member}"]"#, spec.id).as_bytes(),
                    value,
                ));
            }
        }
        list_recovery(version, records)
    }

    /// Kind, list and the sorted IDs one write names.
    type RecordedWrite = (ListChangeKind, String, Vec<String>);

    #[derive(Clone)]
    struct FakeWriter {
        calls: Arc<std::sync::Mutex<Vec<(String, String)>>>,
        writes: Arc<std::sync::Mutex<Vec<RecordedWrite>>>,
        deletions: Arc<std::sync::Mutex<Vec<String>>>,
        labels: Arc<std::sync::Mutex<Vec<ChatLabel>>>,
        result: Arc<std::sync::Mutex<fn() -> LabelWriteResult>>,
        gate: Option<Arc<tokio::sync::Notify>>,
        scope_withdrawal: Arc<whatsapp_rust::wacore::runtime::ShutdownNotifier>,
    }

    impl FakeWriter {
        fn accepting() -> Self {
            Self {
                calls: Default::default(),
                writes: Default::default(),
                deletions: Default::default(),
                labels: Default::default(),
                result: Arc::new(std::sync::Mutex::new(|| Ok(LabelWriteOutcome::Synced))),
                gate: None,
                scope_withdrawal: Default::default(),
            }
        }

        fn rejecting() -> Self {
            let fake = Self::accepting();
            *fake.result.lock().unwrap() =
                || Err(AppStateError::InvalidRequest("invalid label".into()));
            fake
        }

        /// Holds every call until `release` is called, as a slow network does.
        fn held() -> Self {
            Self {
                gate: Some(Arc::new(tokio::sync::Notify::new())),
                ..Self::accepting()
            }
        }

        fn release(&self) {
            self.gate.as_ref().unwrap().notify_one();
        }

        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().unwrap().clone()
        }

        /// Every write in order, with the IDs it names, sorted.
        fn writes(&self) -> Vec<RecordedWrite> {
            self.writes.lock().unwrap().clone()
        }

        fn sender(&self) -> ListWriter {
            let fake = self.clone();
            Arc::new(move |_client, write| {
                let fake = fake.clone();
                Box::pin(async move {
                    let membership = match write {
                        ListWrite::AddChat { list, jid } => {
                            Some((ListChangeKind::AddChat, list, vec![jid.to_string()]))
                        }
                        ListWrite::RemoveChat { list, jids } => Some((
                            ListChangeKind::RemoveChat,
                            list,
                            jids.iter().map(Jid::to_string).collect(),
                        )),
                        ListWrite::DeleteList { list } => {
                            fake.deletions.lock().unwrap().push(list);
                            None
                        }
                        ListWrite::WriteLabel(label) => {
                            fake.labels.lock().unwrap().push(label);
                            None
                        }
                    };
                    if let Some((kind, list, mut jids)) = membership {
                        jids.sort();
                        for jid in &jids {
                            fake.calls.lock().unwrap().push((list.clone(), jid.clone()));
                        }
                        fake.writes.lock().unwrap().push((kind, list, jids));
                    }
                    if let Some(gate) = &fake.gate {
                        gate.notified().await;
                    }
                    if fake.scope_withdrawal.subscribe().is_fired() {
                        return Err(AppStateError::StaleConnection);
                    }
                    let result = *fake.result.lock().unwrap();
                    result()
                })
            })
        }
    }

    fn iq_timeout_after_send() -> LabelWriteResult {
        Err(AppStateError::Internal(Box::new(
            whatsapp_rust::IqError::Timeout,
        )))
    }

    /// Id, members, chats being added, chats being removed and whether the
    /// list is editable.
    type ListSummary = (String, Vec<String>, Vec<String>, Vec<String>, bool);

    /// What the worker told the window, in order.
    #[derive(Debug, PartialEq)]
    enum Told {
        Catalog(Option<Vec<ListSummary>>),
        Addition(String, String, Option<String>, ListChangeOutcome),
        Removal(String, String, Option<String>, ListChangeOutcome),
        Creation {
            list: String,
            name: String,
            outcome: ListChangeOutcome,
            chat: Option<String>,
            added: Option<ListChangeOutcome>,
        },
    }

    fn told(events: &std::sync::mpsc::Receiver<Event>) -> Vec<Told> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::CustomLists(lists) => Some(Told::Catalog(lists.map(|lists| {
                    lists
                        .into_iter()
                        .map(|list| {
                            let mut members: Vec<_> = list.members.iter().cloned().collect();
                            members.sort();
                            let mut pending: Vec<_> = list.pending.iter().cloned().collect();
                            pending.sort();
                            let mut removing: Vec<_> =
                                list.pending_removal.iter().cloned().collect();
                            removing.sort();
                            (list.id, members, pending, removing, list.editable)
                        })
                        .collect()
                }))),
                Event::CustomListChange {
                    kind: ListChangeKind::AddChat,
                    chat,
                    list,
                    list_name,
                    outcome,
                } => Some(Told::Addition(chat, list, list_name, outcome)),
                Event::CustomListChange {
                    kind: ListChangeKind::RemoveChat,
                    chat,
                    list,
                    list_name,
                    outcome,
                } => Some(Told::Removal(chat, list, list_name, outcome)),
                Event::CustomListCreation {
                    list,
                    list_name,
                    outcome,
                    chat,
                    added,
                } => Some(Told::Creation {
                    list,
                    name: list_name,
                    outcome,
                    chat,
                    added,
                }),
                _ => None,
            })
            .collect()
    }

    fn additions(told: &[Told]) -> Vec<(&str, &str, ListChangeOutcome)> {
        told.iter()
            .filter_map(|event| match event {
                Told::Addition(chat, list, _, outcome) => Some((&**chat, &**list, *outcome)),
                Told::Catalog(_) | Told::Removal(..) | Told::Creation { .. } => None,
            })
            .collect()
    }

    fn removals(told: &[Told]) -> Vec<(&str, &str, ListChangeOutcome)> {
        told.iter()
            .filter_map(|event| match event {
                Told::Removal(chat, list, _, outcome) => Some((&**chat, &**list, *outcome)),
                Told::Catalog(_) | Told::Addition(..) | Told::Creation { .. } => None,
            })
            .collect()
    }

    fn last_catalog(told: &[Told]) -> Option<&Vec<ListSummary>> {
        told.iter().rev().find_map(|event| match event {
            Told::Catalog(Some(lists)) => Some(lists),
            _ => None,
        })
    }

    impl Fixture {
        async fn with_catalog(
            specs: &[&ListSpec<'_>],
            fake: &FakeWriter,
            archived: &[&str],
        ) -> Self {
            let mut fixture = Self::new(ARCHIVE_ACCOUNT, None).await;
            fixture
                .processor
                .apply_snapshot_recovery(catalog_recovery(1, specs), "regular", &|| true)
                .await
                .unwrap();
            for chat in archived {
                fixture
                    .worker
                    .archive
                    .ensure_chat(chat, "Synthetic chat")
                    .unwrap();
            }
            fixture.worker.custom_lists.writer = Some(fake.sender());
            fixture.worker.custom_lists.withdrawal = Some(fake.scope_withdrawal.subscribe());
            fixture.connect().await;
            assert!(matches!(fixture.worker.status, LinkStatus::Connected));
            told(&fixture.events);
            fixture
        }

        async fn commit_catalog(&self, version: u64, specs: &[&ListSpec<'_>]) {
            self.processor
                .apply_snapshot_recovery(catalog_recovery(version, specs), "regular", &|| true)
                .await
                .unwrap();
        }

        async fn add(&mut self, chat: &str, list: &str) {
            let name = self
                .worker
                .custom_lists
                .stored
                .iter()
                .flatten()
                .find(|stored| stored.definition.id == list)
                .and_then(|stored| stored.raw_name().map(str::to_owned))
                .unwrap_or_default();
            self.add_from_menu(chat, list, &name).await;
        }

        async fn remove(&mut self, chat: &str, list: &str) {
            let name = self
                .worker
                .custom_lists
                .stored
                .iter()
                .flatten()
                .find(|stored| stored.definition.id == list)
                .and_then(|stored| stored.raw_name().map(str::to_owned))
                .unwrap_or_default();
            self.remove_from_menu(chat, list, &name).await;
        }

        async fn remove_from_menu(&mut self, chat: &str, list: &str, name: &str) {
            self.worker
                .handle_command(Command::RemoveChatFromList {
                    chat: chat.into(),
                    list: list.into(),
                    list_name: name.into(),
                })
                .await;
        }

        async fn add_from_menu(&mut self, chat: &str, list: &str, name: &str) {
            self.worker
                .handle_command(Command::AddChatToList {
                    chat: chat.into(),
                    list: list.into(),
                    list_name: name.into(),
                })
                .await;
        }

        /// Runs worker turns until `done`, so completions and rereads that
        /// arrive on their own are processed in the order the worker sees them.
        async fn turns_until(&mut self, what: &str, mut done: impl FnMut(&Fixture) -> bool) {
            for _ in 0..400 {
                if done(self) {
                    return;
                }
                assert!(self.worker.turn(&mut self.inbox, &mut self.tick).await);
            }
            panic!("never reached: {what}");
        }

        async fn handle_list_change_completion(&mut self) {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let command = self
                        .inbox
                        .recv()
                        .await
                        .expect("worker command inbox closed");
                    let completed = matches!(
                        &command,
                        Command::Completed(Completion {
                            done: Done::ListChangeFinished { .. },
                            ..
                        })
                    );
                    self.worker.handle_command(command).await;
                    if completed {
                        break;
                    }
                }
            })
            .await
            .expect("the list change did not complete");
        }
    }

    impl Fixture {
        async fn delete(&mut self, list: &str) {
            self.worker
                .handle_command(Command::DeleteList {
                    list: list.into(),
                    list_name: "Displayed list".into(),
                    confirmed_name: Some(SATURDAY.name.into()),
                })
                .await;
        }
    }

    fn deletion_results(fixture: &Fixture) -> Vec<(String, Option<String>, ListChangeOutcome)> {
        fixture
            .events
            .try_iter()
            .filter_map(|event| match event {
                Event::CustomListDeletion {
                    list,
                    list_name,
                    outcome,
                } => Some((list, list_name, outcome)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn delete_list_requires_reconfirmation_after_store_rename() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        let renamed = ListSpec {
            name: "Renamed in store",
            ..SATURDAY
        };
        fixture.commit_catalog(2, &[&renamed]).await;
        assert_eq!(
            fixture.worker.custom_lists.stored.as_ref().unwrap()[0].raw_name(),
            Some(SATURDAY.name)
        );
        fixture
            .worker
            .handle_command(Command::DeleteList {
                list: LIST.into(),
                list_name: SATURDAY.name.into(),
                confirmed_name: Some(SATURDAY.name.into()),
            })
            .await;
        assert!(
            fixture.worker.custom_lists.pending.is_empty(),
            "a rename in the guarded store must block the stale confirmation"
        );
        assert_eq!(
            deletion_results(&fixture),
            [(
                LIST.into(),
                Some(SATURDAY.name.into()),
                ListChangeOutcome::Unavailable
            )]
        );
        assert_eq!(
            fixture.worker.custom_lists.stored.as_ref().unwrap()[0].raw_name(),
            Some(renamed.name)
        );
        assert!(fake.deletions.lock().unwrap().is_empty());
        fixture
            .worker
            .handle_command(Command::DeleteList {
                list: LIST.into(),
                list_name: renamed.name.into(),
                confirmed_name: Some(renamed.name.into()),
            })
            .await;
        fixture.handle_list_change_completion().await;
        assert_eq!(*fake.deletions.lock().unwrap(), [LIST]);
    }

    #[tokio::test]
    async fn explicit_list_refresh_replies_without_a_catalogue_change() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        let (reply, mut result) = mpsc::channel(1);
        fixture
            .worker
            .handle_command(Command::RefreshCustomLists { reply })
            .await;
        assert_eq!(result.try_recv(), Ok(ListRefreshOutcome::Synced));
        assert!(fixture.events.try_iter().next().is_none());
        fixture.worker.identity.me_pn = Some("15550009999@s.whatsapp.net".into());
        let (reply, mut result) = mpsc::channel(1);
        fixture
            .worker
            .handle_command(Command::RefreshCustomLists { reply })
            .await;
        assert_eq!(result.try_recv(), Ok(ListRefreshOutcome::Failed));
        assert!(fixture.events.try_iter().next().is_none());
        assert!(fake.deletions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn round2_manual_refresh_distinguishes_unknown_projection_from_failed_verification() {
        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        fixture.worker.set_status(LinkStatus::Connected);
        let (reply, mut readable) = mpsc::channel(1);
        fixture
            .worker
            .handle_command(Command::RefreshCustomLists { reply })
            .await;
        fixture.worker.identity.me_pn = Some(OTHER_ACCOUNT.into());
        let (reply, mut failed) = mpsc::channel(1);
        fixture
            .worker
            .handle_command(Command::RefreshCustomLists { reply })
            .await;
        assert_eq!(readable.try_recv(), Ok(ListRefreshOutcome::Unavailable));
        assert_eq!(failed.try_recv(), Ok(ListRefreshOutcome::Failed));
    }

    #[tokio::test]
    async fn withdrawn_scope_cannot_confirm_delete_before_disconnected() {
        for complete_first in [true, false] {
            let fake = FakeWriter::held();
            let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
            fixture.delete(LIST).await;
            tokio::time::timeout(Duration::from_secs(5), async {
                while fake.deletions.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the delete must be in flight");
            lists(&fixture.events);
            fake.scope_withdrawal.notify();
            let replacement = whatsapp_rust::wacore::runtime::ShutdownNotifier::new();
            fixture.worker.custom_lists.withdrawal = Some(replacement.subscribe());
            fixture.commit_catalog(2, &[]).await;
            if complete_first {
                fake.release();
                fixture.handle_list_change_completion().await;
            } else {
                assert!(fixture.worker.refresh_custom_lists().await);
            }
            assert!(fixture.worker.status.is_connected());
            let observed: Vec<_> = fixture.events.try_iter().collect();
            assert!(observed.iter().any(|event| matches!(
                event, Event::CustomLists(Some(lists)) if lists.is_empty()
            )));
            assert!(
                !observed
                    .iter()
                    .any(|event| matches!(event, Event::CustomListDeletion { .. })),
                "the catalogue can update but a withdrawn guard cannot settle a deletion"
            );
            assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
            if !complete_first {
                fake.release();
                fixture.handle_list_change_completion().await;
                assert!(deletion_results(&fixture).is_empty());
            }
            fixture.worker.set_status(LinkStatus::Disconnected {
                reason: "synthetic".into(),
            });
            assert!(fixture.worker.custom_lists.pending.is_empty());
            assert_eq!(*fake.deletions.lock().unwrap(), [LIST]);
        }
    }

    #[tokio::test]
    async fn delete_list_confirms_only_from_synced_absence_and_never_resends() {
        let outcomes: [fn() -> LabelWriteResult; 4] = [
            || Ok(LabelWriteOutcome::Synced),
            || Ok(LabelWriteOutcome::SyncPending),
            || Err(AppStateError::StaleConnection),
            iq_timeout_after_send,
        ];
        for result in outcomes {
            let fake = FakeWriter::accepting();
            *fake.result.lock().unwrap() = result;
            let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT, MEMBER]).await;
            fixture.delete(LIST).await;
            let updates = lists(&fixture.events);
            assert!(
                updates
                    .last()
                    .and_then(Option::as_ref)
                    .is_some_and(|lists| lists[0].pending_delete),
                "deletion must publish a pending list before the SDK replies"
            );
            fixture.handle_list_change_completion().await;
            assert!(deletion_results(&fixture).is_empty());
            assert!(!fixture.worker.apply_custom_list_view(view(
                ChatLabelsSyncState::Partial { version: 2 },
                &[],
                &[],
            )));
            assert!(deletion_results(&fixture).is_empty());
            fixture.delete(LIST).await;
            fixture.add(NEW_CHAT, LIST).await;
            fixture.remove(MEMBER, LIST).await;
            fixture.commit_catalog(2, &[]).await;
            assert!(fixture.worker.refresh_custom_lists().await);
            assert_eq!(
                deletion_results(&fixture),
                [(
                    LIST.into(),
                    Some("Displayed list".into()),
                    ListChangeOutcome::Confirmed
                )]
            );
            assert_eq!(*fake.deletions.lock().unwrap(), [LIST]);
            assert!(fake.writes().is_empty(), "no overlapping membership writes");
        }
    }

    #[tokio::test]
    async fn delete_list_missing_destination_is_unavailable_without_a_write() {
        let fake = FakeWriter::accepting();
        let locked = ListSpec {
            id: "locked",
            immutable: true,
            ..SATURDAY
        };
        let built_in = ListSpec {
            id: "built-in",
            custom: false,
            ..SATURDAY
        };
        let mut fixture = Fixture::with_catalog(&[&SATURDAY, &locked, &built_in], &fake, &[]).await;
        for id in ["missing", "locked", "built-in"] {
            fixture.delete(id).await;
            assert_eq!(
                deletion_results(&fixture),
                [(
                    id.into(),
                    Some("Displayed list".into()),
                    ListChangeOutcome::Unavailable
                )]
            );
        }
        assert!(fake.deletions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn delete_list_rejection_unblocks_the_row() {
        let fake = FakeWriter::rejecting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        fixture.delete(LIST).await;
        assert!(
            !lists(&fixture.events).is_empty(),
            "the delete should be pending"
        );
        fixture.handle_list_change_completion().await;
        let events: Vec<_> = fixture.events.try_iter().collect();
        assert!(matches!(
            events.as_slice(),
            [Event::CustomLists(Some(lists)), Event::CustomListDeletion { outcome: ListChangeOutcome::Rejected, .. }]
                if !lists[0].pending_delete
        ));
    }

    #[tokio::test]
    async fn delete_list_is_blocked_by_an_inflight_membership_change() {
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[MEMBER]).await;
        fixture.remove(MEMBER, LIST).await;
        fixture.delete(LIST).await;
        assert_eq!(
            deletion_results(&fixture),
            [(
                LIST.into(),
                Some("Displayed list".into()),
                ListChangeOutcome::Unavailable
            )]
        );
        fake.release();
        fixture.handle_list_change_completion().await;
        assert!(fake.deletions.lock().unwrap().is_empty());
        assert_eq!(fake.writes().len(), 1);
    }

    #[tokio::test]
    async fn delete_list_discards_the_old_accounts_completion() {
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        fixture.delete(LIST).await;
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        fixture
            .worker
            .handle_command(Command::ForgetPendingListChanges)
            .await;
        assert!(fixture.worker.custom_lists.pending.is_empty());
        fixture.commit_catalog(2, &[]).await;
        fake.release();
        fixture.handle_list_change_completion().await;
        assert!(deletion_results(&fixture).is_empty());
    }

    #[tokio::test]
    async fn delete_list_patch_removes_memberships_without_removing_chats() {
        use whatsapp_rust::{
            wacore::appstate::{encode_record, expand_app_state_keys, schemas::LABEL_EDIT},
            waproto::codec::syncd_patch_decode,
        };

        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[MEMBER]).await;
        let path = fixture.dir.path().join("session.db");
        let db = SqliteDatabase::open(path.to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let store = db.store(1);
        assert_eq!(
            store
                .read_chat_labels()
                .await
                .unwrap()
                .chats_for_label(LIST)
                .next(),
            Some(&MEMBER.parse::<Jid>().unwrap())
        );
        fixture.delete(LIST).await;
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        fixture.handle_list_change_completion().await;
        assert!(deletion_results(&fixture).is_empty());

        let mut value = wa::SyncActionValue::default();
        value.label_edit_action.get_or_insert_default().deleted = Some(true);
        value.timestamp = Some(1_800_000_000_000);
        let index = format!(r#"["label_edit","{LIST}"]"#);
        let (mutation, _) = encode_record(
            wa::syncd_mutation::SyncdOperation::Set,
            index.as_bytes(),
            &value,
            &expand_app_state_keys(&[17; 32]),
            b"synthetic-key",
            &[1; 16],
            LABEL_EDIT.version as i32,
        );
        let (bytes, base_version) = fixture
            .processor
            .build_patch("regular", vec![mutation])
            .await
            .unwrap();
        let mut patch = syncd_patch_decode(&bytes).unwrap();
        let mut version = wa::SyncdVersion::default();
        version.version = Some(base_version + 1);
        patch.version = version.into();
        let (decoded, state, _) = fixture
            .processor
            .process_patch_list(
                PatchList {
                    name: WAPatchName::Regular,
                    has_more_patches: false,
                    patches: vec![patch],
                    snapshot: None,
                    snapshot_ref: None,
                    error: None,
                },
                true,
            )
            .await
            .unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].index, ["label_edit", LIST]);
        assert_eq!(state.version, 2);
        assert!(fixture.worker.refresh_custom_lists().await);
        assert_eq!(
            deletion_results(&fixture),
            [(
                LIST.into(),
                Some("Displayed list".into()),
                ListChangeOutcome::Confirmed
            )]
        );
        let persisted = store.read_chat_labels().await.unwrap();
        assert!(persisted.is_synced());
        assert!(persisted.labels.is_empty() && persisted.memberships.is_empty());
        let raw = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let rows: i64 = raw
            .query_row(
                "SELECT COUNT(*) FROM chat_label_entries WHERE device_id = 1 AND label_id = ?1",
                [LIST],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            rows, 0,
            "an empty view must not hide leftover association rows"
        );
        assert!(fixture.worker.archive.chat(MEMBER).unwrap().is_some());
    }

    async fn add_and_confirm(chat: &str) {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[chat]).await;

        fixture.add(chat, LIST).await;
        fixture
            .turns_until("the request is sent", |_| !fake.calls().is_empty())
            .await;
        assert_eq!(
            fake.calls(),
            [(LIST.to_owned(), chat.to_owned())],
            "the chat was not sent to the list"
        );
        let sent = told(&fixture.events);
        let catalog = last_catalog(&sent).expect("the pending request reaches the window");
        assert_eq!(
            catalog,
            &[(
                LIST.into(),
                vec![MEMBER.into()],
                vec![chat.into()],
                vec![],
                true
            )],
            "pending is shown apart from the members"
        );

        fixture.turns(3 * REREAD_TICKS).await;
        let waiting = told(&fixture.events);
        assert!(
            additions(&waiting).is_empty(),
            "the SDK accepting the request was shown as done: {waiting:?}"
        );
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        assert_eq!(fake.calls().len(), 1, "a tick sent the request again");

        fixture
            .commit_catalog(
                2,
                &[&ListSpec {
                    members: &[MEMBER, chat],
                    ..SATURDAY
                }],
            )
            .await;
        assert!(
            told(&fixture.events).is_empty(),
            "a commit alone gives the worker no signal"
        );
        fixture
            .turns_until("the tick confirms the commit", |f| {
                f.worker.custom_lists.pending.is_empty()
            })
            .await;
        let confirmed = told(&fixture.events);
        assert_eq!(
            additions(&confirmed),
            [(chat, LIST, ListChangeOutcome::Confirmed)]
        );
        let catalog = last_catalog(&confirmed).unwrap();
        let mut members = vec![MEMBER.to_owned(), chat.to_owned()];
        members.sort();
        assert_eq!(catalog, &[(LIST.into(), members, vec![], vec![], true)]);
        assert!(matches!(confirmed.last(), Some(Told::Addition(..))));
        assert_eq!(fake.calls().len(), 1);
    }

    #[tokio::test]
    async fn an_individual_chat_is_added_and_confirmed_only_by_the_committed_projection() {
        add_and_confirm(NEW_CHAT).await;
    }

    #[tokio::test]
    async fn a_group_is_added_and_confirmed_only_by_the_committed_projection() {
        add_and_confirm(NEW_GROUP).await;
    }

    #[tokio::test]
    async fn a_verified_catalog_does_not_start_an_addition_without_a_live_guard() {
        let mut fixture =
            Fixture::with_catalog(&[&SATURDAY], &FakeWriter::accepting(), &[NEW_CHAT]).await;
        fixture.worker.custom_lists.writer = None;
        assert!(fixture.worker.refresh_custom_lists().await);
        told(&fixture.events);

        fixture.add(NEW_CHAT, LIST).await;

        assert!(
            fixture.worker.custom_lists.pending.is_empty(),
            "unguarded write entered the pending queue"
        );
        assert_eq!(
            additions(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)]
        );
    }

    #[tokio::test]
    async fn ambiguous_guarded_results_wait_for_persisted_membership_without_resending() {
        let outcomes: [fn() -> LabelWriteResult; 3] = [
            || Err(AppStateError::StaleConnection),
            || Err(AppStateError::NotConnected),
            || Ok(LabelWriteOutcome::SyncPending),
        ];
        for outcome in outcomes {
            let fake = FakeWriter::held();
            *fake.result.lock().unwrap() = outcome;
            let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
            fixture.add(NEW_CHAT, LIST).await;
            fixture
                .turns_until("the request is in flight", |_| !fake.calls().is_empty())
                .await;
            told(&fixture.events);
            fake.release();
            fixture.handle_list_change_completion().await;

            assert!(additions(&told(&fixture.events)).is_empty());
            assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
            let request = fixture.worker.custom_lists.last_request;
            fixture.add(NEW_CHAT, LIST).await;
            assert_eq!(fixture.worker.custom_lists.last_request, request);
            assert_eq!(fake.calls().len(), 1);

            fixture
                .commit_catalog(
                    2,
                    &[&ListSpec {
                        members: &[MEMBER, NEW_CHAT],
                        ..SATURDAY
                    }],
                )
                .await;
            fixture.turns(2 * REREAD_TICKS).await;
            assert_eq!(
                additions(&told(&fixture.events)),
                [(NEW_CHAT, LIST, ListChangeOutcome::Confirmed)]
            );
            assert_eq!(fake.calls().len(), 1);
        }
    }

    #[tokio::test]
    async fn a_sent_addition_with_an_iq_timeout_cannot_be_submitted_again() {
        let fake = FakeWriter::held();
        *fake.result.lock().unwrap() = iq_timeout_after_send;
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.add(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the first submission is sent", |_| fake.calls().len() == 1)
            .await;
        told(&fixture.events);
        fake.release();
        fixture.handle_list_change_completion().await;

        let request = fixture.worker.custom_lists.last_request;
        fixture.add(NEW_CHAT, LIST).await;
        assert_eq!(fixture.worker.custom_lists.last_request, request);
        assert_eq!(
            fake.calls().len(),
            1,
            "a second write was sent after the first IQ timed out"
        );
        assert!(additions(&told(&fixture.events)).is_empty());
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);

        fixture
            .commit_catalog(
                2,
                &[&ListSpec {
                    members: &[MEMBER, NEW_CHAT],
                    ..SATURDAY
                }],
            )
            .await;
        fixture.turns(2 * REREAD_TICKS).await;
        assert_eq!(
            additions(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Confirmed)]
        );
        assert_eq!(fake.calls().len(), 1);
    }

    #[tokio::test]
    async fn a_chat_already_in_the_list_sends_nothing_and_shows_nothing() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[MEMBER]).await;
        fixture.add(MEMBER, LIST).await;
        fixture.turns(REREAD_TICKS).await;
        assert!(fake.calls().is_empty());
        assert!(fixture.worker.custom_lists.pending.is_empty());
        assert!(additions(&told(&fixture.events)).is_empty());
    }

    #[tokio::test]
    async fn the_same_pair_is_not_sent_again_while_it_is_pending() {
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.add(NEW_CHAT, LIST).await;
        let request = fixture.worker.custom_lists.last_request;
        fixture.add(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the first request is sent", |_| !fake.calls().is_empty())
            .await;
        assert_eq!(fake.calls().len(), 1);
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        assert_eq!(fixture.worker.custom_lists.last_request, request);

        fake.release();
        fixture.handle_list_change_completion().await;
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        fixture.add(NEW_CHAT, LIST).await;
        assert_eq!(fixture.worker.custom_lists.last_request, request);
        assert_eq!(
            fake.calls().len(),
            1,
            "an accepted but unconfirmed pair was resent"
        );
    }

    #[tokio::test]
    async fn learning_a_pending_chats_alias_republishes_it_without_resending() {
        const ALIAS: &str = "12345@lid";
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[ALIAS]).await;
        fixture.add(ALIAS, LIST).await;
        fixture
            .turns_until("the LID request is sent", |_| !fake.calls().is_empty())
            .await;
        assert_eq!(last_catalog(&told(&fixture.events)).unwrap()[0].2, [ALIAS]);

        fixture.worker.learn_lid("12345", "15550000002");
        assert!(fixture.worker.archive.chat(NEW_CHAT).unwrap().is_some());
        fixture.add(NEW_CHAT, LIST).await;
        fixture.turns(REREAD_TICKS).await;
        let events = told(&fixture.events);
        assert_eq!(fake.calls(), [(LIST.into(), ALIAS.into())]);
        assert!(additions(&events).is_empty());
        let catalog = last_catalog(&events).expect("alias learning must republish pending lists");
        assert_eq!(
            catalog,
            &[(
                LIST.into(),
                vec![MEMBER.into()],
                vec![NEW_CHAT.into()],
                vec![],
                true
            )]
        );
        fake.release();
    }

    #[tokio::test]
    async fn removing_a_shown_destination_before_activation_keeps_its_name() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;

        fixture.worker.emit_custom_lists();
        let Some(Event::CustomLists(Some(shown))) = fixture.events.try_recv().ok() else {
            panic!("expected the catalogue shown in the menu");
        };
        let shown = &shown[0];
        assert!(shown.editable);
        assert_eq!(shown.name.as_deref(), Some("Saturday"));
        assert!(shown.pending.is_empty());

        fixture.commit_catalog(2, &[]).await;
        fixture
            .add_from_menu(NEW_CHAT, &shown.id, shown.name.as_deref().unwrap())
            .await;
        fixture.turns(REREAD_TICKS).await;
        assert!(fake.calls().is_empty());
        assert!(fixture.worker.custom_lists.pending.is_empty());
        assert_eq!(
            told(&fixture.events),
            [
                Told::Catalog(Some(vec![])),
                Told::Addition(
                    NEW_CHAT.into(),
                    shown.id.clone(),
                    shown.name.clone(),
                    ListChangeOutcome::Unavailable,
                ),
            ],
            "stale menu activation must keep the displayed destination name"
        );
    }

    #[tokio::test]
    async fn removing_a_pending_destination_reports_its_original_name_once() {
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.add(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the request is in flight", |_| !fake.calls().is_empty())
            .await;
        told(&fixture.events);

        fixture
            .commit_catalog(
                2,
                &[&ListSpec {
                    name: "Renamed",
                    ..SATURDAY
                }],
            )
            .await;
        assert!(fixture.worker.refresh_custom_lists().await);
        let after_rename = told(&fixture.events);
        assert!(additions(&after_rename).is_empty());
        assert_eq!(last_catalog(&after_rename).unwrap()[0].2, [NEW_CHAT]);

        fixture.commit_catalog(3, &[]).await;
        assert!(fixture.worker.refresh_custom_lists().await);
        assert_eq!(
            told(&fixture.events),
            [
                Told::Catalog(Some(vec![])),
                Told::Addition(
                    NEW_CHAT.into(),
                    LIST.into(),
                    Some(SATURDAY.name.into()),
                    ListChangeOutcome::Unavailable,
                ),
            ],
        );
        assert!(fixture.worker.custom_lists.pending.is_empty());
        fake.release();
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(additions(&told(&fixture.events)).is_empty());
        assert_eq!(fake.calls(), [(LIST.into(), NEW_CHAT.into())]);
    }

    #[tokio::test]
    async fn a_rejection_is_reported_and_the_pair_can_be_tried_again() {
        let fake = FakeWriter::rejecting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.add(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the rejection arrives", |f| {
                f.worker.custom_lists.pending.is_empty()
            })
            .await;
        let rejected = told(&fixture.events);
        assert_eq!(
            additions(&rejected),
            [(NEW_CHAT, LIST, ListChangeOutcome::Rejected)]
        );
        assert_eq!(
            last_catalog(&rejected).unwrap(),
            &[(LIST.into(), vec![MEMBER.into()], vec![], vec![], true)]
        );

        fixture.add(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the second request is sent", |_| fake.calls().len() == 2)
            .await;
    }

    #[tokio::test]
    async fn a_list_that_gains_the_chat_in_another_list_does_not_confirm_this_one() {
        let fake = FakeWriter::accepting();
        let other = ListSpec {
            id: OTHER_LIST,
            name: "Sunday",
            members: &[],
            ..SATURDAY
        };
        let mut fixture = Fixture::with_catalog(&[&SATURDAY, &other], &fake, &[NEW_CHAT]).await;
        fixture.add(NEW_CHAT, LIST).await;
        fixture.handle_list_change_completion().await;
        told(&fixture.events);

        fixture
            .commit_catalog(
                2,
                &[
                    &SATURDAY,
                    &ListSpec {
                        members: &[NEW_CHAT],
                        ..other
                    },
                ],
            )
            .await;
        fixture.turns(3 * REREAD_TICKS).await;
        let after = told(&fixture.events);
        assert!(additions(&after).is_empty(), "{after:?}");
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    }

    #[tokio::test]
    async fn a_result_from_before_a_disconnect_logout_or_account_switch_is_discarded() {
        for (change, timeout) in [
            ("disconnect", false),
            ("logout", false),
            ("switch", false),
            ("switch", true),
        ] {
            let fake = FakeWriter::held();
            if timeout {
                *fake.result.lock().unwrap() = iq_timeout_after_send;
            }
            let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
            fixture.add(NEW_CHAT, LIST).await;
            fixture
                .turns_until("the request is in flight", |_| !fake.calls().is_empty())
                .await;
            told(&fixture.events);

            match change {
                "disconnect" => fixture.worker.set_status(LinkStatus::Disconnected {
                    reason: "synthetic".into(),
                }),
                "logout" => fixture.worker.on_logged_out().await,
                _ => {
                    fixture
                        .worker
                        .handle_command(Command::ForgetPendingListChanges)
                        .await
                }
            }
            assert!(fixture.worker.custom_lists.pending.is_empty());
            fake.release();
            fixture.turns(3 * REREAD_TICKS).await;
            let after = told(&fixture.events);
            assert!(
                additions(&after).is_empty(),
                "a result of the old session reached the window after {change}: {after:?}"
            );
            assert!(
                last_catalog(&after).is_none_or(|lists| lists
                    .iter()
                    .all(|list| list.2.is_empty() && list.3.is_empty())),
                "a pending state outlived its session after {change}: {after:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_late_answer_of_an_old_connection_never_settles_the_same_pair_on_the_new_one() {
        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.add(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the first request is in flight", |_| {
                fake.calls().len() == 1
            })
            .await;
        fixture.worker.set_status(LinkStatus::Disconnected {
            reason: "synthetic".into(),
        });
        fixture.worker.set_status(LinkStatus::Connected);
        fixture.add(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the second request is in flight", |_| {
                fake.calls().len() == 2
            })
            .await;
        told(&fixture.events);

        *fake.result.lock().unwrap() = || Err(AppStateError::StaleConnection);
        fake.release();
        fixture.turns(3 * REREAD_TICKS).await;
        let after = told(&fixture.events);
        assert!(additions(&after).is_empty(), "{after:?}");
        assert_eq!(
            fixture.worker.custom_lists.pending.len(),
            1,
            "the old connection's answer settled the new request"
        );
    }

    #[tokio::test]
    async fn valid_jids_absent_from_the_account_archive_never_reach_the_mutator() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[]).await;
        let alias = "12345@lid";
        fixture
            .worker
            .identity
            .lid_to_pn
            .insert("12345".into(), "15550000002".into());
        fixture
            .worker
            .archive
            .ensure_chat(NEW_CHAT, "Removed person")
            .unwrap();
        assert!(fixture.worker.archive.delete_chat(NEW_CHAT, 0).unwrap());
        assert_eq!(fixture.worker.canonical_str(alias), NEW_CHAT);
        assert!(fixture.worker.archive.chat(NEW_CHAT).unwrap().is_none());
        assert!(fixture.worker.archive.chat(NEW_GROUP).unwrap().is_none());

        fixture.add(alias, LIST).await;
        fixture.add(NEW_GROUP, LIST).await;
        fixture.turns(2 * REREAD_TICKS).await;

        assert!(
            fake.calls().is_empty(),
            "unarchived JID reached the mutator"
        );
        assert!(fixture.worker.custom_lists.pending.is_empty());
        assert_eq!(
            additions(&told(&fixture.events)),
            [
                (NEW_CHAT, LIST, ListChangeOutcome::Unavailable),
                (NEW_GROUP, LIST, ListChangeOutcome::Unavailable)
            ]
        );
    }

    #[tokio::test]
    async fn nothing_is_sent_without_a_connected_synced_editable_destination() {
        let fake = FakeWriter::accepting();
        let favourites = ListSpec {
            id: "favourites",
            name: "Favourites",
            custom: false,
            members: &[],
            ..SATURDAY
        };
        let locked = ListSpec {
            id: "locked",
            name: "Locked",
            immutable: true,
            members: &[],
            ..SATURDAY
        };
        let mut fixture =
            Fixture::with_catalog(&[&SATURDAY, &favourites, &locked], &fake, &[NEW_CHAT]).await;
        for (chat, list) in [
            (NEW_CHAT, "missing"),
            (NEW_CHAT, "favourites"),
            (NEW_CHAT, "locked"),
            ("120363000000000002@newsletter", LIST),
            ("status@broadcast", LIST),
            ("not a jid", LIST),
        ] {
            fixture.add(chat, list).await;
            assert_eq!(
                additions(&told(&fixture.events)),
                [(chat, list, ListChangeOutcome::Unavailable)],
                "{chat} in {list}"
            );
        }

        fixture.rewrite_label_state("label_flags = label_flags & ~1");
        fixture.add(NEW_CHAT, LIST).await;
        assert_eq!(
            additions(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)],
            "a partial projection was used as a destination"
        );
        fixture.rewrite_label_state("label_flags = label_flags | 1");

        fixture.worker.set_status(LinkStatus::Connecting);
        fixture.add(NEW_CHAT, LIST).await;
        assert_eq!(
            additions(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)],
            "a session that is not connected was used"
        );
        assert!(fake.calls().is_empty());
        assert!(fixture.worker.custom_lists.pending.is_empty());
    }

    #[tokio::test]
    async fn another_accounts_store_and_an_unknown_catalog_are_never_a_destination() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::new(OTHER_ACCOUNT, Some(&[MEMBER])).await;
        fixture
            .worker
            .archive
            .ensure_chat(NEW_CHAT, "Synthetic chat")
            .unwrap();
        fixture.worker.custom_lists.writer = Some(fake.sender());
        fixture.connect().await;
        told(&fixture.events);
        fixture.start_bot_like_the_worker();
        fixture.worker.set_status(LinkStatus::Connected);
        fixture.add(NEW_CHAT, LIST).await;
        assert_eq!(
            additions(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)]
        );

        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        fixture
            .worker
            .archive
            .ensure_chat(NEW_CHAT, "Synthetic chat")
            .unwrap();
        fixture.worker.custom_lists.writer = Some(fake.sender());
        fixture.connect().await;
        fixture.add(NEW_CHAT, LIST).await;
        assert_eq!(
            additions(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)]
        );
        assert!(fake.calls().is_empty());
    }

    // Removing a chat from a list. A removal is confirmed by the chat's
    // absence from the committed projection and nothing else.

    fn with_members<'a>(members: &'a [&'a str]) -> ListSpec<'a> {
        ListSpec {
            members,
            ..SATURDAY
        }
    }

    async fn remove_and_confirm(chat: &str) {
        let fake = FakeWriter::accepting();
        let stored = [MEMBER, chat];
        let before = with_members(&stored);
        let mut fixture = Fixture::with_catalog(&[&before], &fake, &[chat]).await;

        fixture.remove(chat, LIST).await;
        fixture
            .turns_until("the request is sent", |_| !fake.calls().is_empty())
            .await;
        assert_eq!(
            fake.writes(),
            [(
                ListChangeKind::RemoveChat,
                LIST.to_owned(),
                vec![chat.to_owned()]
            )],
            "the chat was not removed from the list"
        );
        let mut members = vec![MEMBER.to_owned(), chat.to_owned()];
        members.sort();
        let sent = told(&fixture.events);
        assert_eq!(
            last_catalog(&sent).expect("the pending removal reaches the window"),
            &[(
                LIST.into(),
                members.clone(),
                vec![],
                vec![chat.into()],
                true
            )],
            "a pending removal is shown apart from the members and the additions"
        );

        fixture.turns(3 * REREAD_TICKS).await;
        let waiting = told(&fixture.events);
        assert!(
            removals(&waiting).is_empty(),
            "the SDK accepting the request was shown as done: {waiting:?}"
        );
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        assert_eq!(fake.calls().len(), 1, "a tick sent the request again");

        fixture.commit_catalog(2, &[&SATURDAY]).await;
        assert!(
            told(&fixture.events).is_empty(),
            "a commit alone gives the worker no signal"
        );
        fixture
            .turns_until("the tick confirms the commit", |f| {
                f.worker.custom_lists.pending.is_empty()
            })
            .await;
        let confirmed = told(&fixture.events);
        assert_eq!(
            removals(&confirmed),
            [(chat, LIST, ListChangeOutcome::Confirmed)]
        );
        assert!(additions(&confirmed).is_empty());
        assert_eq!(
            last_catalog(&confirmed).unwrap(),
            &[(LIST.into(), vec![MEMBER.into()], vec![], vec![], true)]
        );
        assert!(matches!(confirmed.last(), Some(Told::Removal(..))));
        assert_eq!(fake.calls().len(), 1);
    }

    #[tokio::test]
    async fn an_individual_chat_is_removed_and_confirmed_only_by_the_committed_projection() {
        remove_and_confirm(NEW_CHAT).await;
    }

    #[tokio::test]
    async fn a_group_is_removed_and_confirmed_only_by_the_committed_projection() {
        remove_and_confirm(NEW_GROUP).await;
    }

    #[tokio::test]
    async fn a_verified_catalog_does_not_start_a_removal_without_a_live_guard() {
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let mut fixture =
            Fixture::with_catalog(&[&both], &FakeWriter::accepting(), &[NEW_CHAT]).await;
        fixture.worker.custom_lists.writer = None;
        assert!(fixture.worker.refresh_custom_lists().await);
        told(&fixture.events);

        fixture.remove(NEW_CHAT, LIST).await;

        assert!(
            fixture.worker.custom_lists.pending.is_empty(),
            "unguarded write entered the pending queue"
        );
        assert_eq!(
            removals(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)]
        );
    }

    #[tokio::test]
    async fn ambiguous_guarded_removals_wait_for_persisted_absence_without_resending() {
        let outcomes: [fn() -> LabelWriteResult; 4] = [
            || Err(AppStateError::StaleConnection),
            || Err(AppStateError::NotConnected),
            || Ok(LabelWriteOutcome::SyncPending),
            iq_timeout_after_send,
        ];
        for outcome in outcomes {
            let fake = FakeWriter::held();
            *fake.result.lock().unwrap() = outcome;
            let both = with_members(&[MEMBER, NEW_CHAT]);
            let mut fixture = Fixture::with_catalog(&[&both], &fake, &[NEW_CHAT]).await;
            fixture.remove(NEW_CHAT, LIST).await;
            fixture
                .turns_until("the request is in flight", |_| !fake.calls().is_empty())
                .await;
            told(&fixture.events);
            fake.release();
            fixture.handle_list_change_completion().await;

            assert!(removals(&told(&fixture.events)).is_empty());
            assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
            let request = fixture.worker.custom_lists.last_request;
            fixture.remove(NEW_CHAT, LIST).await;
            assert_eq!(fixture.worker.custom_lists.last_request, request);
            assert_eq!(fake.calls().len(), 1, "an unconfirmed removal was resent");

            fixture.commit_catalog(2, &[&SATURDAY]).await;
            fixture.turns(2 * REREAD_TICKS).await;
            assert_eq!(
                removals(&told(&fixture.events)),
                [(NEW_CHAT, LIST, ListChangeOutcome::Confirmed)]
            );
            assert_eq!(fake.calls().len(), 1);
        }
    }

    #[tokio::test]
    async fn a_removal_rejection_is_reported_and_the_pair_can_be_tried_again() {
        let fake = FakeWriter::rejecting();
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let mut fixture = Fixture::with_catalog(&[&both], &fake, &[NEW_CHAT]).await;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the rejection arrives", |f| {
                f.worker.custom_lists.pending.is_empty()
            })
            .await;
        let rejected = told(&fixture.events);
        assert_eq!(
            removals(&rejected),
            [(NEW_CHAT, LIST, ListChangeOutcome::Rejected)]
        );
        let mut members = vec![MEMBER.to_owned(), NEW_CHAT.to_owned()];
        members.sort();
        assert_eq!(
            last_catalog(&rejected).unwrap(),
            &[(LIST.into(), members, vec![], vec![], true)]
        );

        fixture.remove(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the second request is sent", |_| fake.calls().len() == 2)
            .await;
    }

    #[tokio::test]
    async fn a_chat_outside_the_list_is_never_removed() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture.turns(REREAD_TICKS).await;
        assert!(fake.calls().is_empty());
        assert!(fixture.worker.custom_lists.pending.is_empty());
        assert!(removals(&told(&fixture.events)).is_empty());
    }

    #[tokio::test]
    async fn opposite_requests_for_one_pair_are_not_sent_while_one_is_pending() {
        let fake = FakeWriter::held();
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let mut fixture = Fixture::with_catalog(&[&both], &fake, &[NEW_CHAT]).await;
        fixture.remove(NEW_CHAT, LIST).await;
        let request = fixture.worker.custom_lists.last_request;
        fixture.add(NEW_CHAT, LIST).await;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the removal is sent", |_| !fake.calls().is_empty())
            .await;
        assert_eq!(
            fake.writes(),
            [(
                ListChangeKind::RemoveChat,
                LIST.to_owned(),
                vec![NEW_CHAT.to_owned()]
            )]
        );
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        assert_eq!(fixture.worker.custom_lists.last_request, request);
        fake.release();

        let fake = FakeWriter::held();
        let mut fixture = Fixture::with_catalog(&[&SATURDAY], &fake, &[NEW_CHAT]).await;
        fixture.add(NEW_CHAT, LIST).await;
        let request = fixture.worker.custom_lists.last_request;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the addition is sent", |_| !fake.calls().is_empty())
            .await;
        assert_eq!(fake.calls().len(), 1);
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        assert_eq!(fixture.worker.custom_lists.last_request, request);
        fake.release();
    }

    #[tokio::test]
    async fn deleting_the_list_during_a_removal_reports_its_original_name_once() {
        let fake = FakeWriter::held();
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let mut fixture = Fixture::with_catalog(&[&both], &fake, &[NEW_CHAT]).await;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the request is in flight", |_| !fake.calls().is_empty())
            .await;
        told(&fixture.events);

        fixture
            .commit_catalog(
                2,
                &[&ListSpec {
                    name: "Renamed",
                    ..both
                }],
            )
            .await;
        assert!(fixture.worker.refresh_custom_lists().await);
        let after_rename = told(&fixture.events);
        assert!(removals(&after_rename).is_empty());
        assert_eq!(last_catalog(&after_rename).unwrap()[0].3, [NEW_CHAT]);

        fixture.commit_catalog(3, &[]).await;
        assert!(fixture.worker.refresh_custom_lists().await);
        assert_eq!(
            told(&fixture.events),
            [
                Told::Catalog(Some(vec![])),
                Told::Removal(
                    NEW_CHAT.into(),
                    LIST.into(),
                    Some(SATURDAY.name.into()),
                    ListChangeOutcome::Unavailable,
                ),
            ],
        );
        assert!(fixture.worker.custom_lists.pending.is_empty());
        fake.release();
        fixture.turns(3 * REREAD_TICKS).await;
        assert!(removals(&told(&fixture.events)).is_empty());
        assert_eq!(fake.calls(), [(LIST.into(), NEW_CHAT.into())]);
    }

    #[tokio::test]
    async fn a_chat_leaving_another_list_does_not_confirm_a_removal() {
        let fake = FakeWriter::accepting();
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let other = ListSpec {
            id: OTHER_LIST,
            name: "Sunday",
            members: &[NEW_CHAT],
            ..SATURDAY
        };
        let mut fixture = Fixture::with_catalog(&[&both, &other], &fake, &[NEW_CHAT]).await;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture.handle_list_change_completion().await;
        told(&fixture.events);

        fixture
            .commit_catalog(
                2,
                &[
                    &both,
                    &ListSpec {
                        members: &[],
                        ..other
                    },
                ],
            )
            .await;
        fixture.turns(3 * REREAD_TICKS).await;
        let after = told(&fixture.events);
        assert!(removals(&after).is_empty(), "{after:?}");
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
    }

    #[tokio::test]
    async fn a_removal_names_every_id_the_list_stores_for_the_chat() {
        let fake = FakeWriter::accepting();
        let stored = with_members(&["101@lid", MEMBER]);
        let mut fixture = Fixture::with_catalog(&[&stored], &fake, &[MEMBER]).await;
        fixture.worker.learn_lid("101", "15550000001");

        fixture.remove(MEMBER, LIST).await;
        fixture
            .turns_until("the removal is sent", |_| !fake.writes().is_empty())
            .await;
        assert_eq!(
            fake.writes(),
            [(
                ListChangeKind::RemoveChat,
                LIST.to_owned(),
                vec!["101@lid".to_owned(), MEMBER.to_owned()]
            )]
        );

        fixture
            .commit_catalog(2, &[&with_members(&["101@lid"])])
            .await;
        fixture.turns(2 * REREAD_TICKS).await;
        let partial = told(&fixture.events);
        assert!(
            removals(&partial).is_empty(),
            "one stored ID leaving confirmed the removal: {partial:?}"
        );
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);

        fixture.commit_catalog(3, &[&with_members(&[])]).await;
        fixture.turns(2 * REREAD_TICKS).await;
        assert_eq!(
            removals(&told(&fixture.events)),
            [(MEMBER, LIST, ListChangeOutcome::Confirmed)]
        );
        assert_eq!(fake.writes().len(), 1);
    }

    #[tokio::test]
    async fn removal_uses_exact_sqlite_association_indexes() {
        const PN_DEVICE: &str = "15550000001:7@s.whatsapp.net";
        const LID: &str = "101@lid";
        const LID_DEVICE: &str = "101:9@lid";
        let fake = FakeWriter::accepting();
        let stored = with_members(&[MEMBER, PN_DEVICE, LID, LID_DEVICE, PN_DEVICE]);
        let mut fixture = Fixture::with_catalog(&[&stored], &fake, &[MEMBER]).await;
        fixture.worker.learn_lid("101", "15550000001");
        let view = fixture.client.labels().view().await.unwrap();
        let mut indexes: Vec<_> = view
            .chats_for_label(LIST)
            .map(ToString::to_string)
            .collect();
        indexes.sort();
        assert_eq!(indexes, [LID_DEVICE, LID, PN_DEVICE, MEMBER]);

        fixture.remove(MEMBER, LIST).await;
        fixture.handle_list_change_completion().await;
        assert_eq!(
            fake.writes(),
            [(ListChangeKind::RemoveChat, LIST.into(), indexes)],
            "the write must preserve each SQLite association index exactly once"
        );
    }

    async fn check_withdrawn_scope(kind: ListChangeKind, complete_first: bool) {
        let fake = FakeWriter::held();
        let before = with_members(match kind {
            ListChangeKind::AddChat => &[],
            ListChangeKind::RemoveChat => &[MEMBER],
        });
        let mut fixture = Fixture::with_catalog(&[&before], &fake, &[MEMBER]).await;
        fixture
            .worker
            .change_list(
                ListChangeTarget::Chat {
                    kind,
                    id: MEMBER.into(),
                },
                LIST.into(),
                SATURDAY.name.into(),
            )
            .await;
        fixture
            .turns_until("the original request is in flight", |_| {
                !fake.writes().is_empty()
            })
            .await;
        assert_eq!(fixture.worker.custom_lists.pending.len(), 1);
        told(&fixture.events);
        fake.scope_withdrawal.notify();
        let replacement_scope = whatsapp_rust::wacore::runtime::ShutdownNotifier::new();
        fixture.worker.custom_lists.withdrawal = Some(replacement_scope.subscribe());
        let after = with_members(match kind {
            ListChangeKind::AddChat => &[MEMBER],
            ListChangeKind::RemoveChat => &[],
        });
        fixture.commit_catalog(2, &[&after]).await;
        if complete_first {
            fake.release();
            fixture.handle_list_change_completion().await;
        } else {
            assert!(fixture.worker.refresh_custom_lists().await);
        }
        assert!(matches!(fixture.worker.status, LinkStatus::Connected));
        let observed = told(&fixture.events);
        assert!(
            additions(&observed).is_empty() && removals(&observed).is_empty(),
            "stale {kind:?} was confirmed before Disconnected: {observed:?}"
        );
        let catalog = last_catalog(&observed).expect("the read-only catalog still updates");
        assert_eq!(catalog[0].1, after.members);
        if !complete_first {
            fake.release();
            fixture.handle_list_change_completion().await;
            let observed = told(&fixture.events);
            assert!(additions(&observed).is_empty() && removals(&observed).is_empty());
        }
        fixture.worker.set_status(LinkStatus::Disconnected {
            reason: "synthetic".into(),
        });
        assert!(fixture.worker.custom_lists.pending.is_empty());
        assert_eq!(fake.writes().len(), 1);
    }

    #[tokio::test]
    async fn withdrawn_scope_cannot_confirm_add_on_completion() {
        check_withdrawn_scope(ListChangeKind::AddChat, true).await;
    }

    #[tokio::test]
    async fn withdrawn_scope_cannot_confirm_removal_on_completion() {
        check_withdrawn_scope(ListChangeKind::RemoveChat, true).await;
    }

    #[tokio::test]
    async fn withdrawn_scope_cannot_confirm_add_on_catalog_refresh() {
        check_withdrawn_scope(ListChangeKind::AddChat, false).await;
    }

    #[tokio::test]
    async fn withdrawn_scope_cannot_confirm_removal_on_catalog_refresh() {
        check_withdrawn_scope(ListChangeKind::RemoveChat, false).await;
    }

    #[tokio::test]
    async fn a_removal_by_phone_number_uses_the_lid_the_list_stores() {
        let fake = FakeWriter::accepting();
        let stored = with_members(&["101@lid"]);
        let mut fixture = Fixture::with_catalog(&[&stored], &fake, &[MEMBER]).await;
        fixture.worker.learn_lid("101", "15550000001");

        fixture.remove(MEMBER, LIST).await;
        fixture
            .turns_until("the removal is sent", |_| !fake.writes().is_empty())
            .await;
        assert_eq!(
            fake.writes(),
            [(
                ListChangeKind::RemoveChat,
                LIST.to_owned(),
                vec!["101@lid".to_owned()]
            )]
        );
    }

    #[tokio::test]
    async fn learning_a_pending_removals_alias_republishes_it_without_resending() {
        const ALIAS: &str = "12345@lid";
        let fake = FakeWriter::held();
        let stored = with_members(&[ALIAS]);
        let mut fixture = Fixture::with_catalog(&[&stored], &fake, &[ALIAS]).await;
        fixture.remove(ALIAS, LIST).await;
        fixture
            .turns_until("the LID request is sent", |_| !fake.calls().is_empty())
            .await;
        assert_eq!(last_catalog(&told(&fixture.events)).unwrap()[0].3, [ALIAS]);

        fixture.worker.learn_lid("12345", "15550000002");
        fixture.remove(NEW_CHAT, LIST).await;
        fixture.turns(REREAD_TICKS).await;
        let events = told(&fixture.events);
        assert_eq!(fake.calls(), [(LIST.into(), ALIAS.into())]);
        assert!(removals(&events).is_empty());
        assert_eq!(
            last_catalog(&events).expect("alias learning must republish pending lists"),
            &[(
                LIST.into(),
                vec![NEW_CHAT.into()],
                vec![],
                vec![NEW_CHAT.into()],
                true
            )]
        );
        fake.release();
    }

    #[tokio::test]
    async fn removing_a_chat_from_a_destination_deleted_before_activation_keeps_its_name() {
        let fake = FakeWriter::accepting();
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let mut fixture = Fixture::with_catalog(&[&both], &fake, &[NEW_CHAT]).await;

        fixture.worker.emit_custom_lists();
        let Some(Event::CustomLists(Some(shown))) = fixture.events.try_recv().ok() else {
            panic!("expected the catalogue shown in the menu");
        };
        let shown = &shown[0];
        assert!(shown.members.contains(NEW_CHAT));

        fixture.commit_catalog(2, &[]).await;
        fixture
            .remove_from_menu(NEW_CHAT, &shown.id, shown.name.as_deref().unwrap())
            .await;
        fixture.turns(REREAD_TICKS).await;
        assert!(fake.calls().is_empty());
        assert!(fixture.worker.custom_lists.pending.is_empty());
        assert_eq!(
            told(&fixture.events),
            [
                Told::Catalog(Some(vec![])),
                Told::Removal(
                    NEW_CHAT.into(),
                    shown.id.clone(),
                    shown.name.clone(),
                    ListChangeOutcome::Unavailable,
                ),
            ],
            "stale menu activation must keep the displayed destination name"
        );
    }

    #[tokio::test]
    async fn a_removal_result_from_before_a_disconnect_logout_or_account_switch_is_discarded() {
        for (change, timeout) in [
            ("disconnect", false),
            ("logout", false),
            ("switch", false),
            ("switch", true),
        ] {
            let fake = FakeWriter::held();
            if timeout {
                *fake.result.lock().unwrap() = iq_timeout_after_send;
            }
            let both = with_members(&[MEMBER, NEW_CHAT]);
            let mut fixture = Fixture::with_catalog(&[&both], &fake, &[NEW_CHAT]).await;
            fixture.remove(NEW_CHAT, LIST).await;
            fixture
                .turns_until("the request is in flight", |_| !fake.calls().is_empty())
                .await;
            told(&fixture.events);

            match change {
                "disconnect" => fixture.worker.set_status(LinkStatus::Disconnected {
                    reason: "synthetic".into(),
                }),
                "logout" => fixture.worker.on_logged_out().await,
                _ => {
                    fixture
                        .worker
                        .handle_command(Command::ForgetPendingListChanges)
                        .await
                }
            }
            assert!(fixture.worker.custom_lists.pending.is_empty());
            fake.release();
            fixture.turns(3 * REREAD_TICKS).await;
            let after = told(&fixture.events);
            assert!(
                removals(&after).is_empty(),
                "a result of the old session reached the window after {change}: {after:?}"
            );
            assert!(
                last_catalog(&after).is_none_or(|lists| lists
                    .iter()
                    .all(|list| list.2.is_empty() && list.3.is_empty())),
                "a pending state outlived its session after {change}: {after:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_late_answer_of_an_old_connection_never_settles_the_same_removal_on_the_new_one() {
        let fake = FakeWriter::held();
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let mut fixture = Fixture::with_catalog(&[&both], &fake, &[NEW_CHAT]).await;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the first request is in flight", |_| {
                fake.calls().len() == 1
            })
            .await;
        fixture.worker.set_status(LinkStatus::Disconnected {
            reason: "synthetic".into(),
        });
        fixture.worker.set_status(LinkStatus::Connected);
        fixture.remove(NEW_CHAT, LIST).await;
        fixture
            .turns_until("the second request is in flight", |_| {
                fake.calls().len() == 2
            })
            .await;
        told(&fixture.events);

        *fake.result.lock().unwrap() = || Err(AppStateError::StaleConnection);
        fake.release();
        fixture.turns(3 * REREAD_TICKS).await;
        let after = told(&fixture.events);
        assert!(removals(&after).is_empty(), "{after:?}");
        assert_eq!(
            fixture.worker.custom_lists.pending.len(),
            1,
            "the old connection's answer settled the new request"
        );
    }

    #[tokio::test]
    async fn a_chat_missing_from_the_archive_is_never_removed() {
        let fake = FakeWriter::accepting();
        let both = with_members(&[MEMBER, NEW_CHAT, NEW_GROUP]);
        let mut fixture = Fixture::with_catalog(&[&both], &fake, &[]).await;
        fixture.remove(NEW_CHAT, LIST).await;
        fixture.remove(NEW_GROUP, LIST).await;
        fixture.turns(2 * REREAD_TICKS).await;
        assert!(
            fake.calls().is_empty(),
            "unarchived JID reached the mutator"
        );
        assert!(fixture.worker.custom_lists.pending.is_empty());
        assert_eq!(
            removals(&told(&fixture.events)),
            [
                (NEW_CHAT, LIST, ListChangeOutcome::Unavailable),
                (NEW_GROUP, LIST, ListChangeOutcome::Unavailable)
            ]
        );
    }

    #[tokio::test]
    async fn nothing_is_removed_without_a_connected_synced_editable_destination() {
        let fake = FakeWriter::accepting();
        let both = with_members(&[MEMBER, NEW_CHAT]);
        let favourites = ListSpec {
            id: "favourites",
            name: "Favourites",
            custom: false,
            members: &[NEW_CHAT],
            ..SATURDAY
        };
        let locked = ListSpec {
            id: "locked",
            name: "Locked",
            immutable: true,
            members: &[NEW_CHAT],
            ..SATURDAY
        };
        let mut fixture =
            Fixture::with_catalog(&[&both, &favourites, &locked], &fake, &[NEW_CHAT]).await;
        for (chat, list) in [
            (NEW_CHAT, "missing"),
            (NEW_CHAT, "favourites"),
            (NEW_CHAT, "locked"),
            ("120363000000000002@newsletter", LIST),
            ("status@broadcast", LIST),
            ("not a jid", LIST),
        ] {
            fixture.remove(chat, list).await;
            assert_eq!(
                removals(&told(&fixture.events)),
                [(chat, list, ListChangeOutcome::Unavailable)],
                "{chat} in {list}"
            );
        }

        fixture.rewrite_label_state("label_flags = label_flags & ~1");
        fixture.remove(NEW_CHAT, LIST).await;
        assert_eq!(
            removals(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)],
            "a partial projection was used as a source"
        );
        fixture.rewrite_label_state("label_flags = label_flags | 1");

        fixture.worker.set_status(LinkStatus::Connecting);
        fixture.remove(NEW_CHAT, LIST).await;
        assert_eq!(
            removals(&told(&fixture.events)),
            [(NEW_CHAT, LIST, ListChangeOutcome::Unavailable)],
            "a session that is not connected was used"
        );
        assert!(fake.calls().is_empty());
        assert!(fixture.worker.custom_lists.pending.is_empty());
    }

    #[tokio::test]
    async fn another_accounts_store_and_an_unknown_catalog_are_never_a_removal_source() {
        let fake = FakeWriter::accepting();
        let mut fixture = Fixture::new(OTHER_ACCOUNT, Some(&[MEMBER])).await;
        fixture
            .worker
            .archive
            .ensure_chat(MEMBER, "Synthetic chat")
            .unwrap();
        fixture.worker.custom_lists.writer = Some(fake.sender());
        fixture.connect().await;
        told(&fixture.events);
        fixture.start_bot_like_the_worker();
        fixture.worker.set_status(LinkStatus::Connected);
        fixture.remove_from_menu(MEMBER, LIST, "Saturday").await;
        assert_eq!(
            removals(&told(&fixture.events)),
            [(MEMBER, LIST, ListChangeOutcome::Unavailable)]
        );

        let mut fixture = Fixture::new(ARCHIVE_ACCOUNT, None).await;
        fixture
            .worker
            .archive
            .ensure_chat(MEMBER, "Synthetic chat")
            .unwrap();
        fixture.worker.custom_lists.writer = Some(fake.sender());
        fixture.connect().await;
        fixture.remove_from_menu(MEMBER, LIST, "Saturday").await;
        assert_eq!(
            removals(&told(&fixture.events)),
            [(MEMBER, LIST, ListChangeOutcome::Unavailable)]
        );
        assert!(fake.calls().is_empty());
    }

    mod creation;
    mod recovery;
    mod rename;
}
