use super::*;
mod catalogue;
mod execution;
mod planning;
mod projection;
mod reconciliation;
mod recovery;
use crate::model::{CustomChatList, ListChangeKind, ListChangeOutcome};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::collections::VecDeque;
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
mod tests;
