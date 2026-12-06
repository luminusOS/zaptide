use super::{Input, NativeApplication};
use crate::{
    account::AccountId,
    backend::{ListBatchOperation, ListBatchResult, ListBatchStatus},
    model::{
        ListChangeKind, ListChangeOutcome,
        batch_chat_results::{BatchChatResults, Operation, Outcome},
    },
};
use relm4::ComponentSender;

pub(super) const LIST_RESULTS_PAGE_SIZE: usize = 20;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FlowStep {
    Waiting,
    StartMembers,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchPhase {
    Definition,
    Members,
}

pub(super) struct PendingBatch {
    flow: BatchFlow,
    phase: BatchPhase,
    list: String,
    name: String,
    previous_name: String,
    add: Vec<String>,
    remove: Vec<String>,
    creating: bool,
}

impl PendingBatch {
    fn message(&self) -> String {
        let renamed = self
            .flow
            .operations
            .iter()
            .find(|(operation, _)| *operation == ListBatchOperation::Rename);
        let name = if renamed.is_some_and(|(_, status)| {
            *status != Some(ListBatchStatus::Settled(ListChangeOutcome::Confirmed))
        }) {
            &self.previous_name
        } else {
            &self.name
        };
        self.flow.message(name)
    }
}

pub(super) struct ListEdit {
    pub list: String,
    pub old_name: Option<String>,
    pub name: String,
    pub color: Option<i32>,
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

pub(super) struct BatchFlow {
    account: AccountId,
    id: u64,
    operations: Vec<(ListBatchOperation, Option<ListBatchStatus>)>,
    waiting_rename: bool,
    results: Option<BatchChatResults<AccountId>>,
}

impl BatchFlow {
    fn create(account: AccountId, id: u64, members: Vec<String>) -> Self {
        let mut flow = Self::edit(account, id, false, members, Vec::new());
        flow.operations
            .insert(0, (ListBatchOperation::Create, None));
        flow
    }
    pub(super) fn edit(
        account: AccountId,
        id: u64,
        rename: bool,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Self {
        let snapshot = add.iter().chain(&remove).cloned().collect::<Vec<_>>();
        let mut operations = Vec::new();
        if rename {
            operations.push((ListBatchOperation::Rename, None));
        }
        for (kind, chats) in [
            (ListChangeKind::AddChat, add),
            (ListChangeKind::RemoveChat, remove),
        ] {
            operations.extend(
                chats
                    .into_iter()
                    .enumerate()
                    .map(|(index, chat)| (ListBatchOperation::Member { index, kind, chat }, None)),
            );
        }
        Self {
            account,
            id,
            operations,
            waiting_rename: rename,
            results: Some(BatchChatResults::new(account, id, snapshot)),
        }
    }

    pub(super) fn apply(&mut self, account: AccountId, result: ListBatchResult) -> FlowStep {
        if account != self.account
            || result.batch_id != self.id
            || (self.waiting_rename && result.operation != ListBatchOperation::Rename)
        {
            return FlowStep::Waiting;
        }
        let Some((_, status)) = self
            .operations
            .iter_mut()
            .find(|(operation, status)| *operation == result.operation && status.is_none())
        else {
            return FlowStep::Waiting;
        };
        *status = Some(result.status.clone());
        if result.operation == ListBatchOperation::Rename {
            self.waiting_rename = false;
            if result.status != ListBatchStatus::Settled(ListChangeOutcome::Confirmed) {
                for (_, status) in &mut self.operations {
                    if status.is_none() {
                        *status = Some(ListBatchStatus::NotAttempted);
                    }
                }
                return FlowStep::Finished;
            }
            if self.operations.iter().any(|(_, status)| status.is_none()) {
                return FlowStep::StartMembers;
            }
        }
        if self.operations.iter().all(|(_, status)| status.is_some()) {
            FlowStep::Finished
        } else {
            FlowStep::Waiting
        }
    }

    #[cfg(test)]
    pub(super) fn not_attempted(&self) -> usize {
        self.operations
            .iter()
            .filter(|(_, status)| *status == Some(ListBatchStatus::NotAttempted))
            .count()
    }

    fn closed(&mut self) {
        if self.waiting_rename {
            for (operation, status) in &mut self.operations {
                if status.is_none() {
                    *status = Some(if *operation == ListBatchOperation::Rename {
                        ListBatchStatus::Unconfirmed
                    } else {
                        ListBatchStatus::NotAttempted
                    });
                }
            }
        } else {
            for (_, status) in &mut self.operations {
                if status.is_none() {
                    *status = Some(ListBatchStatus::Unconfirmed);
                }
            }
        }
    }

    fn retryable(&self) -> bool {
        if self
            .operations
            .iter()
            .any(|(_, status)| matches!(status, None | Some(ListBatchStatus::Unconfirmed)))
        {
            return false;
        }
        if let Some((operation, status)) = self.operations.iter().find(|(operation, _)| {
            matches!(
                operation,
                ListBatchOperation::Create | ListBatchOperation::Rename
            )
        }) {
            if matches!(status, Some(ListBatchStatus::NotAttempted))
                || matches!(status, Some(ListBatchStatus::Settled(outcome)) if *outcome != ListChangeOutcome::Confirmed)
            {
                return true;
            }
            if *operation == ListBatchOperation::Create {
                return false;
            }
        }
        self.operations.iter().any(|(_, status)| {
            matches!(status, Some(ListBatchStatus::Settled(outcome)) if *outcome != ListChangeOutcome::Confirmed)
        })
    }

    fn rename_confirmed(&self) -> bool {
        self.operations.iter().any(|(operation, status)| {
            *operation == ListBatchOperation::Rename
                && *status == Some(ListBatchStatus::Settled(ListChangeOutcome::Confirmed))
        })
    }

    fn member_details(&mut self) -> String {
        let Some(results) = self.results.as_mut() else {
            return String::new();
        };
        for (operation, status) in &self.operations {
            let ListBatchOperation::Member { kind, chat, .. } = operation else {
                continue;
            };
            let operation = match kind {
                ListChangeKind::AddChat => Operation::Add,
                ListChangeKind::RemoveChat => Operation::Remove,
            };
            let outcome = match status {
                Some(ListBatchStatus::Settled(ListChangeOutcome::Confirmed)) => Outcome::Confirmed,
                Some(ListBatchStatus::Settled(ListChangeOutcome::Rejected)) => Outcome::Rejected,
                Some(ListBatchStatus::Settled(ListChangeOutcome::Unavailable)) => {
                    Outcome::Unavailable
                }
                Some(ListBatchStatus::Settled(ListChangeOutcome::NameTaken)) => Outcome::NameTaken,
                Some(ListBatchStatus::Settled(ListChangeOutcome::Conflict)) => Outcome::Conflict,
                Some(ListBatchStatus::NotAttempted) => Outcome::NotAttempted,
                Some(ListBatchStatus::Unconfirmed) | None => Outcome::Unconfirmed,
            };
            results.record(self.account, self.id, chat, operation, outcome);
        }
        if results.rows().all(|row| row.outcome == Outcome::Confirmed) {
            return String::new();
        }
        let count = results.rows().count();
        let mut details = Self::format_member_details(results.rows().take(LIST_RESULTS_PAGE_SIZE));
        let omitted = count.saturating_sub(LIST_RESULTS_PAGE_SIZE);
        if omitted > 0 {
            let note = crate::i18n::ngettext(
                "{count} more result. Select View Results to see all results.",
                "{count} more results. Select View Results to see all results.",
                omitted,
            )
            .replace("{count}", &omitted.to_string());
            details.push('\n');
            details.push_str(&note);
        }
        details
    }

    pub(super) fn format_member_details(
        rows: impl IntoIterator<Item = crate::model::batch_chat_results::Row>,
    ) -> String {
        Self::format_presented_details(rows.into_iter().map(|row| {
            crate::model::batch_chat_results::PresentedRow {
                row,
                presentation: None,
            }
        }))
    }

    pub(super) fn format_presented_details<'a>(
        rows: impl IntoIterator<Item = crate::model::batch_chat_results::PresentedRow<'a>>,
    ) -> String {
        use crate::i18n::gettext;
        let mut details = Vec::new();
        for crate::model::batch_chat_results::PresentedRow { row, presentation } in rows {
            let template = match (row.operation, row.outcome) {
                (Operation::Add, Outcome::Confirmed) => gettext("Added “{chat}”."),
                (Operation::Remove, Outcome::Confirmed) => gettext("Removed “{chat}”."),
                (
                    Operation::Add,
                    Outcome::Rejected
                    | Outcome::Unavailable
                    | Outcome::NameTaken
                    | Outcome::Conflict,
                ) => gettext("Could not add “{chat}”."),
                (
                    Operation::Remove,
                    Outcome::Rejected
                    | Outcome::Unavailable
                    | Outcome::NameTaken
                    | Outcome::Conflict,
                ) => gettext("Could not remove “{chat}”."),
                (Operation::Add, Outcome::NotAttempted) => {
                    gettext("Adding “{chat}” was not attempted.")
                }
                (Operation::Remove, Outcome::NotAttempted) => {
                    gettext("Removing “{chat}” was not attempted.")
                }
                (Operation::Add, Outcome::Unconfirmed) => {
                    gettext("Adding “{chat}” was not confirmed.")
                }
                (Operation::Remove, Outcome::Unconfirmed) => {
                    gettext("Removing “{chat}” was not confirmed.")
                }
            };
            let label = gettext("Chat {number}").replace("{number}", &row.number.to_string());
            let label = presentation.map_or(label.clone(), |name| {
                gettext("{label}: {name}")
                    .replace("{label}", &label)
                    .replace("{name}", name)
            });
            details.push(template.replace("{chat}", &label));
        }
        details.join("\n")
    }

    fn message(&self, name: &str) -> String {
        use crate::i18n::{gettext, ngettext};
        let definition = self
            .operations
            .iter()
            .find(|(op, _)| matches!(op, ListBatchOperation::Create | ListBatchOperation::Rename));
        let prefix = match definition {
            Some((
                ListBatchOperation::Create,
                Some(ListBatchStatus::Settled(ListChangeOutcome::Confirmed)),
            )) => gettext("List created."),
            Some((ListBatchOperation::Create, Some(ListBatchStatus::NotAttempted))) => {
                gettext("List creation was not attempted.")
            }
            Some((ListBatchOperation::Create, Some(ListBatchStatus::Unconfirmed))) => {
                gettext("List creation was not confirmed.")
            }
            Some((ListBatchOperation::Create, Some(ListBatchStatus::Settled(outcome)))) => {
                match outcome {
                    ListChangeOutcome::NameTaken => {
                        gettext("Another list already uses this name. Choose a different name.")
                    }
                    ListChangeOutcome::Conflict => gettext(
                        "The synced list does not match the requested list. Check your lists before trying again.",
                    ),
                    ListChangeOutcome::Unavailable => {
                        gettext("Lists are unavailable. Check your connection and try again.")
                    }
                    ListChangeOutcome::Rejected => gettext(
                        "List creation was rejected. Check the name and color, then try again.",
                    ),
                    ListChangeOutcome::Confirmed => unreachable!(),
                }
            }
            Some((ListBatchOperation::Create, None)) => gettext("List creation was not confirmed."),
            Some((
                ListBatchOperation::Rename,
                Some(ListBatchStatus::Settled(ListChangeOutcome::Confirmed)),
            )) => gettext("List name and color updated."),
            Some((ListBatchOperation::Rename, Some(ListBatchStatus::NotAttempted))) => {
                gettext("List name and color were not changed.")
            }
            Some((ListBatchOperation::Rename, Some(ListBatchStatus::Unconfirmed))) => {
                gettext("List name and color change was not confirmed.")
            }
            Some((ListBatchOperation::Rename, Some(ListBatchStatus::Settled(outcome)))) => {
                match outcome {
                    ListChangeOutcome::NameTaken => {
                        gettext("Another list already uses this name. Choose a different name.")
                    }
                    ListChangeOutcome::Conflict => gettext(
                        "The synced list does not match the requested change. Check your lists before trying again.",
                    ),
                    ListChangeOutcome::Unavailable => gettext(
                        "This list is unavailable. Check your connection and list availability.",
                    ),
                    ListChangeOutcome::Rejected => gettext(
                        "The change was rejected. Check the name and color, then try again.",
                    ),
                    ListChangeOutcome::Confirmed => unreachable!(),
                }
            }
            Some((ListBatchOperation::Rename, None)) => {
                gettext("List name and color change was not confirmed.")
            }
            _ => String::new(),
        };
        let (mut confirmed, mut failed, mut not_attempted, mut unconfirmed) = (0, 0, 0, 0);
        for (operation, status) in &self.operations {
            if !matches!(operation, ListBatchOperation::Member { .. }) {
                continue;
            }
            match status {
                Some(ListBatchStatus::Settled(ListChangeOutcome::Confirmed)) => confirmed += 1,
                Some(ListBatchStatus::Settled(_)) => failed += 1,
                Some(ListBatchStatus::NotAttempted) => not_attempted += 1,
                _ => unconfirmed += 1,
            }
        }
        let details = [
            (
                confirmed,
                ngettext("{count} confirmed", "{count} confirmed", confirmed),
            ),
            (failed, ngettext("{count} failed", "{count} failed", failed)),
            (
                not_attempted,
                ngettext(
                    "{count} not attempted",
                    "{count} not attempted",
                    not_attempted,
                ),
            ),
            (
                unconfirmed,
                ngettext("{count} unconfirmed", "{count} unconfirmed", unconfirmed),
            ),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, text)| text.replace("{count}", &count.to_string()))
        .collect::<Vec<_>>();
        let details = if details.is_empty()
            || (confirmed == 1 && failed == 0 && not_attempted == 0 && unconfirmed == 0)
        {
            String::new()
        } else {
            gettext("Chats: {counts}.").replace("{counts}", &details.join(", "))
        };
        let template = match (prefix.is_empty(), details.is_empty()) {
            (true, true) => return gettext("Updated “{list}”").replace("{list}", name),
            (false, true) => gettext("“{list}”: {definition}"),
            (true, false) => gettext("“{list}”: {details}"),
            (false, false) => gettext("“{list}”: {definition} {details}"),
        };
        template
            .replace("{definition}", &prefix)
            .replace("{details}", &details)
            .replace("{list}", name)
    }
}

impl NativeApplication {
    pub(super) fn discard_list_batch_results(&mut self, id: u64) {
        if let Some(pending) = self.list_batch_pending.get_mut(&id) {
            pending.flow.results = None;
        }
        self.list_batch_completed.discard(&self.active_account, id);
    }

    pub(super) fn next_list_batch_id(&mut self) -> Option<u64> {
        self.list_batch_next = self.list_batch_next.checked_add(1)?;
        Some(self.list_batch_next)
    }

    pub(super) fn start_list_creation_batch(
        &mut self,
        id: u64,
        name: String,
        color: Option<i32>,
        members: Vec<String>,
        selection: (Vec<String>, Vec<Option<String>>),
        sender: &ComponentSender<Self>,
    ) {
        let (snapshot, presentations) = selection;
        let mut flow = BatchFlow::create(self.active_account, id, members.clone());
        flow.results = Some(BatchChatResults::new(self.active_account, id, snapshot));
        if let Some(results) = &mut flow.results {
            results.set_presentations(presentations);
            results.retain_chats(|chat| members.iter().any(|member| member == chat));
        }
        self.list_batch_pending.insert(
            id,
            PendingBatch {
                flow,
                phase: BatchPhase::Definition,
                list: String::new(),
                name: name.clone(),
                previous_name: name.clone(),
                add: Vec::new(),
                remove: Vec::new(),
                creating: true,
            },
        );
        let (results, receiver) = tokio::sync::mpsc::unbounded_channel();
        self.backend.as_ref().expect("backend checked").send(
            crate::backend::Command::CreateListBatch {
                batch_id: id,
                name,
                color,
                members,
                results,
            },
        );
        self.watch_list_batch(id, BatchPhase::Definition, receiver, sender);
    }

    pub(super) fn start_list_edit_batch(
        &mut self,
        id: u64,
        edit: ListEdit,
        selection: (Vec<String>, Vec<Option<String>>),
        sender: &ComponentSender<Self>,
    ) {
        let (snapshot, presentations) = selection;
        let ListEdit {
            list,
            old_name,
            name,
            color,
            add,
            remove,
        } = edit;
        let rename = old_name.as_deref() != Some(&name) || color.is_some();
        let mut flow =
            BatchFlow::edit(self.active_account, id, rename, add.clone(), remove.clone());
        flow.results = Some(BatchChatResults::new(self.active_account, id, snapshot));
        if let Some(results) = &mut flow.results {
            results.set_presentations(presentations);
            results.retain_chats(|chat| add.iter().chain(&remove).any(|id| id == chat));
        }
        let phase = if rename {
            BatchPhase::Definition
        } else {
            BatchPhase::Members
        };
        self.list_batch_pending.insert(
            id,
            PendingBatch {
                flow,
                phase,
                list: list.clone(),
                name: name.clone(),
                previous_name: super::sidebar::list_display_name(old_name.as_deref()),
                add,
                remove,
                creating: false,
            },
        );
        if rename {
            let (results, receiver) = tokio::sync::mpsc::unbounded_channel();
            self.backend.as_ref().expect("backend checked").send(
                crate::backend::Command::RenameListBatch {
                    batch_id: id,
                    list,
                    list_name: super::sidebar::list_display_name(old_name.as_deref()),
                    expected_name: old_name,
                    name,
                    color,
                    results,
                },
            );
            self.watch_list_batch(id, phase, receiver, sender);
        } else {
            self.start_list_batch_members(id, sender);
        }
    }

    fn start_list_batch_members(&mut self, id: u64, sender: &ComponentSender<Self>) {
        let Some(pending) = self.list_batch_pending.get_mut(&id) else {
            return;
        };
        pending.phase = BatchPhase::Members;
        let (results, receiver) = tokio::sync::mpsc::unbounded_channel();
        self.backend.as_ref().expect("backend checked").send(
            crate::backend::Command::EditListMembersBatch {
                batch_id: id,
                list: pending.list.clone(),
                list_name: pending.name.clone(),
                add: pending.add.clone(),
                remove: pending.remove.clone(),
                results,
            },
        );
        self.watch_list_batch(id, BatchPhase::Members, receiver, sender);
    }

    fn watch_list_batch(
        &self,
        id: u64,
        phase: BatchPhase,
        mut receiver: tokio::sync::mpsc::UnboundedReceiver<ListBatchResult>,
        sender: &ComponentSender<Self>,
    ) {
        let account = self.active_account;
        let sender = sender.clone();
        relm4::spawn_local(async move {
            while let Some(result) = receiver.recv().await {
                sender.input(Input::ListBatchEvent(account, id, phase, Some(result)));
            }
            sender.input(Input::ListBatchEvent(account, id, phase, None));
        });
    }

    pub(super) fn handle_list_batch_event(
        &mut self,
        account: AccountId,
        id: u64,
        phase: BatchPhase,
        result: Option<ListBatchResult>,
        sender: &ComponentSender<Self>,
    ) {
        if account != self.active_account {
            return;
        }
        let Some(pending) = self
            .list_batch_pending
            .get_mut(&id)
            .filter(|pending| pending.phase == phase)
        else {
            return;
        };
        let step = match result {
            Some(result) => pending.flow.apply(account, result),
            None => {
                pending.flow.closed();
                FlowStep::Finished
            }
        };
        match step {
            FlowStep::Waiting => {}
            FlowStep::StartMembers => self.start_list_batch_members(id, sender),
            FlowStep::Finished => {
                let mut pending = self.list_batch_pending.remove(&id).expect("pending batch");
                if pending.creating {
                    self.list_creating = None;
                }
                let message = pending.message();
                let details = pending.flow.member_details();
                if let Some(results) = pending.flow.results.take()
                    && results.rows().any(|row| row.outcome != Outcome::Confirmed)
                {
                    self.list_batch_completed.retain(results);
                }
                self.finish_list_name_batch(
                    id,
                    (message, details),
                    pending.flow.retryable(),
                    !pending.creating && pending.phase == BatchPhase::Members,
                    pending
                        .flow
                        .rename_confirmed()
                        .then(|| pending.name.clone()),
                    sender,
                );
                self.sync_list_name_dialog();
                self.sync_list_manager(sender);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        account::AccountId,
        backend::{ListBatchOperation, ListBatchResult, ListBatchStatus},
        model::{ListChangeKind, ListChangeOutcome, batch_chat_results::CompletedBatchResults},
    };

    #[test]
    fn creation_outcomes_reach_the_dialog_with_specific_recovery() {
        for (outcome, expected) in [
            (
                ListChangeOutcome::NameTaken,
                "Another list already uses this name. Choose a different name.",
            ),
            (
                ListChangeOutcome::Conflict,
                "The synced list does not match the requested list. Check your lists before trying again.",
            ),
            (
                ListChangeOutcome::Unavailable,
                "Lists are unavailable. Check your connection and try again.",
            ),
            (
                ListChangeOutcome::Rejected,
                "List creation was rejected. Check the name and color, then try again.",
            ),
        ] {
            let mut flow = BatchFlow::create(AccountId::FIRST, 93, vec!["a".into()]);
            assert_eq!(
                flow.apply(
                    AccountId::FIRST,
                    result(
                        93,
                        ListBatchOperation::Create,
                        ListBatchStatus::Settled(outcome)
                    )
                ),
                FlowStep::Waiting
            );
            assert_eq!(
                flow.apply(
                    AccountId::FIRST,
                    result(
                        93,
                        member(0, ListChangeKind::AddChat, "a"),
                        ListBatchStatus::NotAttempted
                    )
                ),
                FlowStep::Finished
            );
            let pending = PendingBatch {
                flow,
                phase: BatchPhase::Definition,
                list: String::new(),
                name: "Weekend".into(),
                previous_name: "Weekend".into(),
                add: vec![],
                remove: vec![],
                creating: true,
            };
            assert!(
                pending.message().contains(expected),
                "{}",
                pending.message()
            );
            assert!(pending.flow.retryable());
            assert_eq!(pending.flow.not_attempted(), 1);
        }
    }

    #[test]
    fn edit_outcomes_reach_the_dialog_with_specific_recovery() {
        for (outcome, expected) in [
            (
                ListChangeOutcome::NameTaken,
                "Another list already uses this name. Choose a different name.",
            ),
            (
                ListChangeOutcome::Conflict,
                "The synced list does not match the requested change. Check your lists before trying again.",
            ),
            (
                ListChangeOutcome::Unavailable,
                "This list is unavailable. Check your connection and list availability.",
            ),
            (
                ListChangeOutcome::Rejected,
                "The change was rejected. Check the name and color, then try again.",
            ),
        ] {
            let mut flow = BatchFlow::edit(AccountId::FIRST, 94, true, vec!["a".into()], vec![]);
            assert_eq!(
                flow.apply(
                    AccountId::FIRST,
                    result(
                        94,
                        ListBatchOperation::Rename,
                        ListBatchStatus::Settled(outcome)
                    )
                ),
                FlowStep::Finished
            );
            let pending = pending_rename(flow);
            assert!(
                pending.message().contains(expected),
                "{}",
                pending.message()
            );
            assert!(pending.flow.retryable());
            assert_eq!(pending.flow.not_attempted(), 1);
        }
    }

    #[test]
    fn retained_results_use_selection_text_for_phone_and_alternate_id() {
        let mut results = BatchChatResults::new(
            AccountId::FIRST,
            92,
            ["unused@lid", "phone@s.whatsapp.net", "other@lid", "42@lid"],
        );
        results.set_presentations(vec![
            Some("Unused".into()),
            Some("+1 555 0100".into()),
            None,
            Some("42".into()),
        ]);
        results.retain_chats(|id| id == "phone@s.whatsapp.net" || id == "42@lid");
        assert!(!results.record(
            AccountId::FIRST,
            92,
            "unused@lid",
            Operation::Add,
            Outcome::Rejected
        ));
        assert!(results.record(
            AccountId::FIRST,
            92,
            "phone@s.whatsapp.net",
            Operation::Add,
            Outcome::Rejected
        ));
        assert!(results.record(
            AccountId::FIRST,
            92,
            "42@lid",
            Operation::Remove,
            Outcome::Unconfirmed
        ));
        let mut store = CompletedBatchResults::new(AccountId::FIRST);
        assert!(store.retain(results));
        let details = BatchFlow::format_presented_details(
            store.presented_rows(&AccountId::FIRST, 92, 0, 10).unwrap(),
        );
        assert_eq!(
            details,
            "Could not add “Chat 2: +1 555 0100”.\nRemoving “Chat 4: 42” was not confirmed."
        );
        assert!(!details.contains('@'));
    }

    #[test]
    fn member_details_never_trust_unproven_names_or_phone_fallbacks() {
        let inputs = [
            ("42@lid", "42"),
            ("123@s.whatsapp.net", "+1 (555) 123-4567"),
            ("99@g.us", "Verified-looking name"),
        ];
        let mut flow = BatchFlow::edit(
            AccountId::FIRST,
            90,
            false,
            inputs.iter().map(|(id, _)| (*id).into()).collect(),
            vec![],
        );
        for (i, (id, _)) in inputs.iter().enumerate() {
            flow.apply(
                AccountId::FIRST,
                result(
                    90,
                    member(i, ListChangeKind::AddChat, id),
                    ListBatchStatus::Settled(ListChangeOutcome::Rejected),
                ),
            );
        }
        let details = flow.member_details();
        assert!(details.contains("Chat 1"));
        assert!(details.contains("Chat 2"));
        assert!(details.contains("Chat 3"));
        for (id, name) in inputs {
            assert!(!details.contains(id));
            assert!(!details.contains(name));
        }
    }

    #[test]
    fn member_details_limit_the_preview_and_report_omitted_results() {
        let count = 120;
        let ids: Vec<String> = (0..count).map(|i| format!("{i}@lid")).collect();
        let mut flow = BatchFlow::edit(AccountId::FIRST, 91, false, ids.clone(), vec![]);
        for (i, id) in ids.iter().enumerate() {
            flow.apply(
                AccountId::FIRST,
                result(
                    91,
                    member(i, ListChangeKind::AddChat, id),
                    ListBatchStatus::Settled(ListChangeOutcome::Rejected),
                ),
            );
        }
        let details = flow.member_details();
        assert_eq!(details.lines().count(), 21);
        assert!(details.contains("Chat 20"));
        assert!(!details.contains("Chat 21"));
        assert!(details.contains("100 more results"));
        assert!(flow.message("List").contains("120 failed"));
    }

    #[test]
    fn a_rename_not_attempted_can_be_edited_without_retrying_an_uncertain_write() {
        let mut flow = BatchFlow::edit(AccountId::FIRST, 8, true, vec!["a".into()], vec![]);
        flow.apply(
            AccountId::FIRST,
            ListBatchResult {
                batch_id: 8,
                list: Some("list".into()),
                operation: ListBatchOperation::Rename,
                status: ListBatchStatus::NotAttempted,
            },
        );
        assert!(flow.retryable());
    }

    #[test]
    fn rename_must_be_confirmed_before_members_are_started() {
        let mut flow = BatchFlow::edit(
            AccountId::FIRST,
            1,
            true,
            vec!["a".into()],
            vec!["b".into()],
        );
        let result = |status| ListBatchResult {
            batch_id: 1,
            list: Some("list".into()),
            operation: ListBatchOperation::Rename,
            status,
        };
        assert_eq!(
            flow.apply(AccountId::FIRST, result(ListBatchStatus::Unconfirmed)),
            FlowStep::Finished
        );
        assert_eq!(flow.not_attempted(), 2);
        let mut flow = BatchFlow::edit(
            AccountId::FIRST,
            1,
            true,
            vec!["a".into()],
            vec!["b".into()],
        );
        assert_eq!(
            flow.apply(
                AccountId::FIRST,
                result(ListBatchStatus::Settled(ListChangeOutcome::Confirmed))
            ),
            FlowStep::StartMembers
        );
        assert_eq!(
            flow.apply(
                AccountId::FIRST,
                ListBatchResult {
                    batch_id: 1,
                    list: Some("list".into()),
                    operation: ListBatchOperation::Member {
                        index: 0,
                        kind: ListChangeKind::AddChat,
                        chat: "a".into()
                    },
                    status: ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
                }
            ),
            FlowStep::Waiting
        );
    }

    #[test]
    fn wrong_account_and_old_batch_cannot_advance() {
        let mut flow = BatchFlow::edit(AccountId::FIRST, 3, true, vec!["a".into()], vec![]);
        let result = ListBatchResult {
            batch_id: 3,
            list: None,
            operation: ListBatchOperation::Rename,
            status: ListBatchStatus::Settled(ListChangeOutcome::Confirmed),
        };
        assert_eq!(flow.apply(AccountId(2), result.clone()), FlowStep::Waiting);
        let mut stale = result;
        stale.batch_id = 2;
        assert_eq!(flow.apply(AccountId::FIRST, stale), FlowStep::Waiting);
    }

    #[test]
    fn partial_creation_does_not_report_unconfirmed_member_as_success() {
        let mut flow = BatchFlow::create(AccountId::FIRST, 4, vec!["a".into(), "b".into()]);
        let make = |operation, status| ListBatchResult {
            batch_id: 4,
            list: Some("list".into()),
            operation,
            status,
        };
        assert_eq!(
            flow.apply(
                AccountId::FIRST,
                make(
                    ListBatchOperation::Create,
                    ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
                )
            ),
            FlowStep::Waiting
        );
        assert_eq!(
            flow.apply(
                AccountId::FIRST,
                make(
                    ListBatchOperation::Member {
                        index: 0,
                        kind: ListChangeKind::AddChat,
                        chat: "a".into()
                    },
                    ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
                )
            ),
            FlowStep::Waiting
        );
        assert_eq!(
            flow.apply(
                AccountId::FIRST,
                make(
                    ListBatchOperation::Member {
                        index: 1,
                        kind: ListChangeKind::AddChat,
                        chat: "b".into()
                    },
                    ListBatchStatus::Unconfirmed
                )
            ),
            FlowStep::Finished
        );
        let message = flow.message("Weekend");
        assert!(message.contains("List created."));
        assert!(message.contains("1 confirmed"));
        assert!(message.contains("1 unconfirmed"));
    }

    #[test]
    fn rejected_rename_never_attempts_members() {
        let mut flow = BatchFlow::edit(
            AccountId::FIRST,
            5,
            true,
            vec!["a".into()],
            vec!["b".into()],
        );
        assert_eq!(
            flow.apply(
                AccountId::FIRST,
                ListBatchResult {
                    batch_id: 5,
                    list: Some("list".into()),
                    operation: ListBatchOperation::Rename,
                    status: ListBatchStatus::Settled(ListChangeOutcome::Rejected)
                }
            ),
            FlowStep::Finished
        );
        assert_eq!(flow.not_attempted(), 2);
        assert!(flow.message("Weekend").contains("2 not attempted"));
    }

    fn member(index: usize, kind: ListChangeKind, chat: &str) -> ListBatchOperation {
        ListBatchOperation::Member {
            index,
            kind,
            chat: chat.into(),
        }
    }

    fn result(
        batch_id: u64,
        operation: ListBatchOperation,
        status: ListBatchStatus,
    ) -> ListBatchResult {
        ListBatchResult {
            batch_id,
            list: Some("list".into()),
            operation,
            status,
        }
    }

    fn confirmed() -> ListBatchStatus {
        ListBatchStatus::Settled(ListChangeOutcome::Confirmed)
    }

    #[test]
    fn a_single_confirmed_chat_is_a_plain_sentence() {
        let mut flow = BatchFlow::create(AccountId::FIRST, 6, vec!["a".into()]);
        flow.apply(
            AccountId::FIRST,
            result(6, ListBatchOperation::Create, confirmed()),
        );
        flow.apply(
            AccountId::FIRST,
            result(6, member(0, ListChangeKind::AddChat, "a"), confirmed()),
        );
        assert_eq!(flow.message("Weekend"), "“Weekend”: List created.");
    }

    #[test]
    fn only_counts_that_are_not_zero_are_reported() {
        let mut flow = BatchFlow::edit(
            AccountId::FIRST,
            7,
            false,
            vec!["a".into(), "b".into()],
            vec!["c".into()],
        );
        for (operation, status) in [
            (member(0, ListChangeKind::AddChat, "a"), confirmed()),
            (member(1, ListChangeKind::AddChat, "b"), confirmed()),
            (
                member(0, ListChangeKind::RemoveChat, "c"),
                ListBatchStatus::Settled(ListChangeOutcome::Rejected),
            ),
        ] {
            flow.apply(AccountId::FIRST, result(7, operation, status));
        }
        assert_eq!(
            flow.message("Weekend"),
            "“Weekend”: Chats: 2 confirmed, 1 failed."
        );
    }

    #[test]
    fn a_members_only_edit_with_one_confirmed_chat_says_the_list_was_updated() {
        let mut flow = BatchFlow::edit(AccountId::FIRST, 9, false, vec!["a".into()], vec![]);
        flow.apply(
            AccountId::FIRST,
            result(9, member(0, ListChangeKind::AddChat, "a"), confirmed()),
        );
        assert_eq!(flow.message("Weekend"), "Updated “Weekend”");
    }

    #[test]
    fn a_message_without_chats_has_no_empty_details_or_double_spaces() {
        let mut flow = BatchFlow::edit(AccountId::FIRST, 10, true, vec![], vec![]);
        flow.apply(
            AccountId::FIRST,
            result(10, ListBatchOperation::Rename, confirmed()),
        );
        assert_eq!(
            flow.message("Weekend"),
            "“Weekend”: List name and color updated."
        );
        let mut flow = BatchFlow::create(AccountId::FIRST, 11, vec![]);
        flow.apply(
            AccountId::FIRST,
            result(
                11,
                ListBatchOperation::Create,
                ListBatchStatus::Settled(ListChangeOutcome::Rejected),
            ),
        );
        assert_eq!(
            flow.message("Weekend"),
            "“Weekend”: List creation was rejected. Check the name and color, then try again."
        );
    }

    fn pending_rename(flow: BatchFlow) -> PendingBatch {
        PendingBatch {
            flow,
            phase: BatchPhase::Definition,
            list: "list".into(),
            name: "Weekend trip".into(),
            previous_name: "Weekend".into(),
            add: vec![],
            remove: vec![],
            creating: false,
        }
    }

    #[test]
    fn a_failed_rename_names_the_list_as_it_is_now() {
        let mut flow = BatchFlow::edit(AccountId::FIRST, 12, true, vec![], vec![]);
        flow.apply(
            AccountId::FIRST,
            result(
                12,
                ListBatchOperation::Rename,
                ListBatchStatus::Settled(ListChangeOutcome::Rejected),
            ),
        );
        assert_eq!(
            pending_rename(flow).message(),
            "“Weekend”: The change was rejected. Check the name and color, then try again."
        );
        let mut flow = BatchFlow::edit(AccountId::FIRST, 13, true, vec![], vec![]);
        flow.apply(
            AccountId::FIRST,
            result(13, ListBatchOperation::Rename, confirmed()),
        );
        assert_eq!(
            pending_rename(flow).message(),
            "“Weekend trip”: List name and color updated."
        );
    }

    #[test]
    fn a_members_only_edit_with_a_definitive_failure_stays_in_the_dialog() {
        let make = |second: ListBatchStatus| {
            let mut flow = BatchFlow::edit(
                AccountId::FIRST,
                14,
                false,
                vec!["a".into()],
                vec!["b".into()],
            );
            flow.apply(
                AccountId::FIRST,
                result(
                    14,
                    member(0, ListChangeKind::AddChat, "a"),
                    ListBatchStatus::Settled(ListChangeOutcome::Rejected),
                ),
            );
            flow.apply(
                AccountId::FIRST,
                result(14, member(0, ListChangeKind::RemoveChat, "b"), second),
            );
            flow
        };
        assert!(make(confirmed()).retryable());
        assert!(make(ListBatchStatus::NotAttempted).retryable());
        assert!(!make(ListBatchStatus::Unconfirmed).retryable());
    }

    #[test]
    fn confirmed_definition_only_allows_retrying_definitive_member_failures_after_rename() {
        let member_result = |id, index, status| {
            result(
                id,
                member(
                    index,
                    ListChangeKind::AddChat,
                    if index == 0 { "a" } else { "b" },
                ),
                status,
            )
        };
        let mut rename = BatchFlow::edit(
            AccountId::FIRST,
            15,
            true,
            vec!["a".into(), "b".into()],
            vec![],
        );
        rename.apply(
            AccountId::FIRST,
            result(15, ListBatchOperation::Rename, confirmed()),
        );
        rename.apply(
            AccountId::FIRST,
            member_result(15, 0, ListBatchStatus::Settled(ListChangeOutcome::Rejected)),
        );
        rename.apply(AccountId::FIRST, member_result(15, 1, confirmed()));
        assert!(rename.retryable());

        let mut uncertain = BatchFlow::edit(
            AccountId::FIRST,
            16,
            true,
            vec!["a".into(), "b".into()],
            vec![],
        );
        uncertain.apply(
            AccountId::FIRST,
            result(16, ListBatchOperation::Rename, confirmed()),
        );
        uncertain.apply(
            AccountId::FIRST,
            member_result(16, 0, ListBatchStatus::Settled(ListChangeOutcome::Rejected)),
        );
        uncertain.apply(
            AccountId::FIRST,
            member_result(16, 1, ListBatchStatus::Unconfirmed),
        );
        assert!(!uncertain.retryable());

        let mut create = BatchFlow::create(AccountId::FIRST, 17, vec!["a".into()]);
        create.apply(
            AccountId::FIRST,
            result(17, ListBatchOperation::Create, confirmed()),
        );
        create.apply(
            AccountId::FIRST,
            member_result(17, 0, ListBatchStatus::Settled(ListChangeOutcome::Rejected)),
        );
        assert!(!create.retryable());
    }

    #[test]
    fn partial_creation_identifies_failed_and_uncertain_chats_without_addresses() {
        let mut flow = BatchFlow::create(
            AccountId::FIRST,
            18,
            vec!["a@s.whatsapp.net".into(), "b@g.us".into(), "c@g.us".into()],
        );
        flow.apply(
            AccountId::FIRST,
            result(18, ListBatchOperation::Create, confirmed()),
        );
        for (index, chat, status) in [
            (
                0,
                "a@s.whatsapp.net",
                ListBatchStatus::Settled(ListChangeOutcome::Rejected),
            ),
            (
                1,
                "b@g.us",
                ListBatchStatus::Settled(ListChangeOutcome::Unavailable),
            ),
            (2, "c@g.us", ListBatchStatus::Unconfirmed),
        ] {
            flow.apply(
                AccountId::FIRST,
                result(18, member(index, ListChangeKind::AddChat, chat), status),
            );
        }
        let details = flow.member_details();
        assert!(details.contains("Chat 1"));
        assert!(details.contains("Chat 2"));
        assert!(details.contains("Chat 3"));
        assert!(!details.contains("Ana"));
        assert!(!details.contains("Family"));
        assert!(details.contains("not confirmed"));
        assert!(!details.contains('@'));
        assert!(!flow.retryable());
    }

    #[test]
    fn results_keep_captured_order_and_reopening_is_read_only() {
        let mut flow = BatchFlow::create(
            AccountId::FIRST,
            19,
            vec!["15551234567@s.whatsapp.net".into(), "42@lid".into()],
        );
        flow.results = Some(BatchChatResults::new(
            AccountId::FIRST,
            19,
            ["42@lid", "15551234567@s.whatsapp.net"],
        ));
        flow.apply(
            AccountId::FIRST,
            result(19, ListBatchOperation::Create, confirmed()),
        );
        flow.apply(
            AccountId::FIRST,
            result(
                19,
                member(0, ListChangeKind::AddChat, "15551234567@s.whatsapp.net"),
                confirmed(),
            ),
        );
        flow.apply(
            AccountId::FIRST,
            result(
                19,
                member(1, ListChangeKind::AddChat, "42@lid"),
                ListBatchStatus::Unconfirmed,
            ),
        );
        let details = flow.member_details();
        assert!(details.contains("Adding “Chat 1” was not confirmed."));
        assert!(details.contains("Added “Chat 2”."));
        assert!(!details.contains("15551234567"));
        assert!(!details.contains("42@lid"));
        assert_eq!(flow.member_details(), details);
        flow.results = None;
        assert!(flow.member_details().is_empty());
    }
}
