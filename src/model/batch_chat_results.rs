//! Private, batch-scoped chat identities and their display-safe results.

use std::{collections::HashMap, fmt};

/// The membership operation associated with a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Add,
    Remove,
}

/// A result without backend error text or identifying information.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Confirmed,
    Rejected,
    Unavailable,
    NameTaken,
    Conflict,
    NotAttempted,
    Unconfirmed,
}

/// A display-safe result. Format `number` with a translated label template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub number: usize,
    pub operation: Operation,
    pub outcome: Outcome,
}

/// A result with the presentation captured when the selection was shown.
pub struct PresentedRow<'a> {
    pub row: Row,
    pub presentation: Option<&'a str>,
}

struct Chat {
    id: String,
    number: usize,
    presentation: Option<String>,
    results: Vec<(Operation, Outcome)>,
}

/// A snapshot owned by one account and one batch; dropping it discards the mapping.
pub struct BatchChatResults<A> {
    account: A,
    batch: u64,
    chats: Vec<Chat>,
}

impl<A: PartialEq> BatchChatResults<A> {
    /// Captures the supplied selection order, keeping the first occurrence of each ID.
    pub fn new(
        account: A,
        batch: u64,
        selected: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let mut chats: Vec<Chat> = Vec::new();
        for id in selected {
            let id = id.into();
            if !chats.iter().any(|chat| chat.id == id) {
                chats.push(Chat {
                    id,
                    number: chats.len() + 1,
                    presentation: None,
                    results: Vec::new(),
                });
            }
        }
        Self {
            account,
            batch,
            chats,
        }
    }

    /// Associates selection-order presentation text without exposing chat identifiers.
    pub fn set_presentations(&mut self, presentations: Vec<Option<String>>) {
        for (chat, presentation) in self.chats.iter_mut().zip(presentations) {
            chat.presentation = presentation;
        }
    }

    /// Discards identities outside the batch while preserving their selection numbers.
    pub fn retain_chats(&mut self, mut includes: impl FnMut(&str) -> bool) {
        self.chats.retain(|chat| includes(&chat.id));
    }

    /// Records the first result for an operation if its account, batch and chat match.
    pub fn record(
        &mut self,
        account: A,
        batch: u64,
        id: &str,
        operation: Operation,
        outcome: Outcome,
    ) -> bool {
        if self.account != account || self.batch != batch {
            return false;
        }
        let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == id) else {
            return false;
        };
        if chat
            .results
            .iter()
            .any(|(existing, _)| *existing == operation)
        {
            return false;
        }
        chat.results.push((operation, outcome));
        true
    }

    /// Iterates in captured selection order without exposing identifiers.
    pub fn rows(&self) -> impl Iterator<Item = Row> + '_ {
        self.chats.iter().flat_map(|chat| {
            chat.results.iter().map(move |&(operation, outcome)| Row {
                number: chat.number,
                operation,
                outcome,
            })
        })
    }

    fn presented_rows(&self) -> impl Iterator<Item = PresentedRow<'_>> + '_ {
        self.chats.iter().flat_map(|chat| {
            chat.results
                .iter()
                .map(move |&(operation, outcome)| PresentedRow {
                    row: Row {
                        number: chat.number,
                        operation,
                        outcome,
                    },
                    presentation: chat.presentation.as_deref(),
                })
        })
    }
}

impl<A> fmt::Debug for BatchChatResults<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchChatResults")
            .field("chat_count", &self.chats.len())
            .finish_non_exhaustive()
    }
}

/// Completed snapshots for the currently active account.
pub struct CompletedBatchResults<A> {
    account: A,
    batches: HashMap<u64, BatchChatResults<A>>,
}

impl<A: PartialEq> CompletedBatchResults<A> {
    /// Creates an empty store for the active account.
    pub fn new(account: A) -> Self {
        Self {
            account,
            batches: HashMap::new(),
        }
    }

    /// Retains the first completed snapshot for a batch in the active account.
    pub fn retain(&mut self, mut snapshot: BatchChatResults<A>) -> bool {
        if self.account != snapshot.account
            || self.rows(&snapshot.account, snapshot.batch, 0, 0).is_some()
        {
            return false;
        }
        snapshot.chats.retain(|chat| !chat.results.is_empty());
        self.batches.insert(snapshot.batch, snapshot);
        true
    }

    /// Returns a bounded slice of display-safe rows for the requested batch.
    pub fn rows(&self, account: &A, batch: u64, offset: usize, limit: usize) -> Option<Vec<Row>> {
        if &self.account != account {
            return None;
        }
        self.batches
            .get(&batch)
            .map(|snapshot| snapshot.rows().skip(offset).take(limit).collect())
    }

    /// Returns a bounded page of result rows and their captured presentation text.
    pub fn presented_rows(
        &self,
        account: &A,
        batch: u64,
        offset: usize,
        limit: usize,
    ) -> Option<impl Iterator<Item = PresentedRow<'_>> + '_> {
        if &self.account != account {
            return None;
        }
        self.batches
            .get(&batch)
            .map(move |snapshot| snapshot.presented_rows().skip(offset).take(limit))
    }

    /// Returns the newest batch with at least one result requiring attention.
    pub fn latest_with_attention(&self, account: &A) -> Option<u64> {
        if &self.account != account {
            return None;
        }
        self.batches
            .iter()
            .filter(|(_, batch)| batch.rows().any(|row| row.outcome != Outcome::Confirmed))
            .map(|(id, _)| *id)
            .max()
    }

    /// Discards all retained results.
    pub fn clear(&mut self) {
        self.batches.clear();
    }

    /// Discards a completed snapshot for the active account.
    pub fn discard(&mut self, account: &A, batch: u64) -> bool {
        &self.account == account && self.batches.remove(&batch).is_some()
    }

    /// Discards all snapshots when the active account changes.
    pub fn switch_account(&mut self, account: A) {
        if self.account != account {
            self.batches.clear();
            self.account = account;
        }
    }
}

impl<A> fmt::Debug for CompletedBatchResults<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompletedBatchResults")
            .field("batch_count", &self.batches.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_results_discard_uninvolved_ids_and_keep_selection_numbers() {
        let mut snapshot =
            BatchChatResults::new(1, 7, ["unused-a", "phone-id", "unused-b", "lid-id"]);
        snapshot.set_presentations(vec![
            Some("unused".into()),
            Some("+1 555 0100".into()),
            None,
            Some("alternate".into()),
        ]);
        assert!(snapshot.record(1, 7, "phone-id", Operation::Add, Outcome::Rejected));
        assert!(snapshot.record(1, 7, "lid-id", Operation::Remove, Outcome::Unconfirmed));
        let mut store = CompletedBatchResults::new(1);
        assert!(store.retain(snapshot));
        let retained = &store.batches[&7];
        assert_eq!(
            retained
                .chats
                .iter()
                .map(|chat| chat.id.as_str())
                .collect::<Vec<_>>(),
            ["phone-id", "lid-id"]
        );
        let rows: Vec<_> = store.presented_rows(&1, 7, 0, 10).unwrap().collect();
        assert_eq!(
            (rows[0].row.number, rows[0].presentation),
            (2, Some("+1 555 0100"))
        );
        assert_eq!(
            (rows[1].row.number, rows[1].presentation),
            (4, Some("alternate"))
        );
        assert_eq!(rows[1].row.outcome, Outcome::Unconfirmed);
        assert_eq!(store.rows(&1, 7, 1, 1).unwrap()[0].number, 4);
        store.switch_account(2);
        assert!(store.rows(&1, 7, 0, 10).is_none());
        store.switch_account(1);
        assert!(store.rows(&1, 7, 0, 10).is_none());
    }

    #[test]
    fn completed_results_are_scoped_paginated_and_discarded() {
        let mut store = CompletedBatchResults::new(1);
        let mut snapshot = BatchChatResults::new(1, 7, ["private-a", "private-b"]);
        assert!(snapshot.record(1, 7, "private-b", Operation::Add, Outcome::Rejected));
        assert!(snapshot.record(1, 7, "private-a", Operation::Remove, Outcome::Confirmed));
        assert!(store.retain(snapshot));
        assert!(!store.retain(BatchChatResults::new(1, 7, ["replacement"])));
        assert_eq!(store.rows(&2, 7, 0, 10), None);
        assert_eq!(store.rows(&1, 8, 0, 10), None);
        let page = store.rows(&1, 7, 1, 1).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].number, 2);
        assert_eq!(page[0].outcome, Outcome::Rejected);
        assert!(store.rows(&1, 7, usize::MAX, 1).unwrap().is_empty());
        assert!(!format!("{store:?}").contains("private"));
        assert!(!store.discard(&2, 7));
        assert!(store.discard(&1, 7));
        assert_eq!(store.rows(&1, 7, 0, 10), None);
    }

    #[test]
    fn switching_accounts_discards_results_and_rejects_stale_snapshots() {
        let mut store = CompletedBatchResults::new(1);
        assert!(store.retain(BatchChatResults::new(1, 7, ["private"])));
        store.switch_account(1);
        assert!(store.rows(&1, 7, 0, 1).is_some());
        store.switch_account(2);
        assert_eq!(store.rows(&1, 7, 0, 1), None);
        assert!(!store.retain(BatchChatResults::new(1, 8, ["stale"])));
        store.switch_account(1);
        assert_eq!(store.rows(&1, 7, 0, 1), None);
    }

    #[test]
    fn latest_attention_is_account_scoped_and_cleared_on_logout() {
        let mut store = CompletedBatchResults::new(1);
        let mut partial = BatchChatResults::new(1, 7, ["synthetic"]);
        assert!(partial.record(1, 7, "synthetic", Operation::Add, Outcome::Unconfirmed));
        assert!(store.retain(partial));
        let mut success = BatchChatResults::new(1, 8, ["synthetic"]);
        assert!(success.record(1, 8, "synthetic", Operation::Add, Outcome::Confirmed));
        assert!(store.retain(success));
        assert_eq!(store.latest_with_attention(&1), Some(7));
        assert_eq!(store.latest_with_attention(&2), None);
        store.clear();
        assert_eq!(store.latest_with_attention(&1), None);
    }

    #[test]
    fn presentation_is_paginated_and_never_in_debug_output() {
        let mut store = CompletedBatchResults::new(1);
        let mut snapshot = BatchChatResults::new(1, 9, ["a", "b"]);
        snapshot.set_presentations(vec![
            Some("private presentation".into()),
            Some("other".into()),
        ]);
        assert!(snapshot.record(1, 9, "a", Operation::Add, Outcome::Unconfirmed));
        assert!(snapshot.record(1, 9, "b", Operation::Add, Outcome::Rejected));
        assert!(!format!("{snapshot:?}").contains("private presentation"));
        assert!(store.retain(snapshot));
        assert!(!format!("{store:?}").contains("private presentation"));
        let page: Vec<_> = store.presented_rows(&1, 9, 1, 1).unwrap().collect();
        assert_eq!(page[0].row.number, 2);
        assert_eq!(page[0].presentation, Some("other"));
        assert!(store.presented_rows(&2, 9, 0, 1).is_none());
    }

    #[test]
    fn selection_order_and_labels_are_stable_across_multiple_operations() {
        let mut snapshot = BatchChatResults::new(1, 7, ["b@lid", "a@lid", "b@lid"]);
        assert!(snapshot.record(1, 7, "a@lid", Operation::Add, Outcome::Rejected));
        assert!(snapshot.record(1, 7, "b@lid", Operation::Remove, Outcome::Unconfirmed));
        assert!(snapshot.record(1, 7, "b@lid", Operation::Add, Outcome::Confirmed));
        let rows: Vec<_> = snapshot.rows().collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].number, 1);
        assert_eq!(rows[0].operation, Operation::Remove);
        assert_eq!(rows[1].number, 1);
        assert_eq!(rows[2].number, 2);
    }

    #[test]
    fn unrelated_accounts_batches_and_chats_cannot_change_snapshot() {
        let mut snapshot = BatchChatResults::new(1, 7, ["a@lid"]);
        assert!(!snapshot.record(2, 7, "a@lid", Operation::Add, Outcome::Rejected));
        assert!(!snapshot.record(1, 8, "a@lid", Operation::Add, Outcome::Rejected));
        assert!(!snapshot.record(1, 7, "b@lid", Operation::Add, Outcome::Rejected));
        assert_eq!(snapshot.rows().count(), 0);
    }

    #[test]
    fn duplicate_results_do_not_overwrite_and_new_batches_start_empty() {
        let mut snapshot = BatchChatResults::new(1, 7, ["a@lid"]);
        assert!(snapshot.record(1, 7, "a@lid", Operation::Add, Outcome::Rejected));
        assert!(!snapshot.record(1, 7, "a@lid", Operation::Add, Outcome::Confirmed));
        assert_eq!(
            snapshot.rows().next().map(|row| row.outcome),
            Some(Outcome::Rejected)
        );
        drop(snapshot);
        let next = BatchChatResults::new(1, 8, ["a@lid"]);
        assert_eq!(next.rows().count(), 0);
    }

    #[test]
    fn display_rows_and_debug_never_include_identifiers() {
        let mut snapshot = BatchChatResults::new(1, 7, ["15551234567@s.whatsapp.net"]);
        snapshot.record(
            1,
            7,
            "15551234567@s.whatsapp.net",
            Operation::Add,
            Outcome::Rejected,
        );
        let text = format!("{snapshot:?} {:?}", snapshot.rows().collect::<Vec<_>>());
        assert!(!text.contains("15551234567"));
        assert!(!text.contains('@'));
        assert_eq!(snapshot.rows().next().map(|row| row.number), Some(1));
    }
}
