//! Tracks a list editor's initial and selected memberships.

use std::collections::{BTreeMap, BTreeSet};

/// A local selection that preserves members not present in the chat catalogue.
pub struct ListMembers {
    initial: BTreeSet<String>,
    selected: BTreeSet<String>,
    choices: BTreeMap<String, bool>,
}

impl ListMembers {
    /// Starts an editor from the committed membership.
    pub fn new(members: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let initial: BTreeSet<String> = members.into_iter().map(Into::into).collect();
        Self {
            selected: initial.clone(),
            initial,
            choices: BTreeMap::new(),
        }
    }

    /// Selects or deselects one canonical chat ID.
    pub fn set(&mut self, chat: &str, selected: bool) {
        self.choices.insert(chat.to_owned(), selected);
        if selected {
            self.selected.insert(chat.to_owned());
        } else {
            self.selected.remove(chat);
        }
    }

    /// Reconciles the committed membership while retaining explicit choices.
    pub fn reconcile(&mut self, members: impl IntoIterator<Item = impl Into<String>>) {
        self.initial = members.into_iter().map(Into::into).collect();
        self.selected.clone_from(&self.initial);
        for (chat, selected) in &self.choices {
            if *selected {
                self.selected.insert(chat.clone());
            } else {
                self.selected.remove(chat);
            }
        }
    }

    /// Discards choices already submitted in a completed batch.
    pub fn discard_choices(&mut self) {
        self.choices.clear();
    }

    /// Returns whether a chat is selected.
    pub fn contains(&self, chat: &str) -> bool {
        self.selected.contains(chat)
    }

    /// Returns the number of selected chats.
    pub fn count(&self) -> usize {
        self.selected.len()
    }

    /// Returns selected chat IDs in a stable order.
    pub fn selected(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }

    /// Returns additions and removals in deterministic order.
    pub fn changes(&self) -> (Vec<String>, Vec<String>) {
        (
            self.selected.difference(&self.initial).cloned().collect(),
            self.initial.difference(&self.selected).cloned().collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::ListMembers;

    #[test]
    fn edit_only_sends_membership_differences() {
        let mut members = ListMembers::new(["a", "hidden"]);
        members.set("a", false);
        members.set("b", true);
        let (add, remove) = members.changes();
        assert_eq!(add, vec!["b"]);
        assert_eq!(remove, vec!["a"]);
    }

    #[test]
    fn undoing_a_selection_clears_its_difference() {
        let mut members = ListMembers::new(["a"]);
        members.set("a", false);
        members.set("a", true);
        members.set("b", true);
        members.set("b", false);
        assert_eq!(members.changes(), (vec![], vec![]));
    }

    #[test]
    fn visible_selection_keeps_unlisted_members_and_counts_them() {
        let mut members = ListMembers::new(["hidden", "visible"]);
        assert!(members.contains("visible"));
        members.set("visible", false);
        members.set("new", true);
        assert!(members.contains("hidden"));
        assert_eq!(members.count(), 2);
    }

    #[test]
    fn catalog_updates_preserve_explicit_choices_and_hidden_members() {
        let mut members = ListMembers::new(["ana", "hidden"]);
        members.set("bruno", true);
        members.set("ana", false);
        members.set("ana", true);
        members.reconcile(["carla", "hidden"]);
        assert_eq!(members.selected(), ["ana", "bruno", "carla", "hidden"]);
        assert_eq!(
            members.changes(),
            (vec!["ana".into(), "bruno".into()], vec![])
        );
        members.reconcile(["bruno", "hidden"]);
        assert_eq!(members.selected(), ["ana", "bruno", "hidden"]);
        assert_eq!(members.changes(), (vec!["ana".into()], vec![]));
        members.discard_choices();
        members.reconcile(["hidden"]);
        assert_eq!(members.selected(), ["hidden"]);
    }
}
