use super::presentation::editable_text;

/// Transcript work a backend batch defers to its end, so a burst of receipts
/// or push names rebuilds the open conversation once instead of per event.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct PendingTranscript {
    pub(super) rows: bool,
    pub(super) text: bool,
}

impl PendingTranscript {
    pub(super) fn mark(&mut self) {
        self.rows = true;
        self.text = true;
    }

    /// For changes that alter rows but not the copied text, such as media
    /// state or avatars.
    pub(super) fn mark_rows(&mut self) {
        self.rows = true;
    }

    pub(super) fn clear(&mut self) {
        self.rows = false;
        self.text = false;
    }
}

pub(super) enum TranscriptChange {
    Message(Box<crate::model::Message>),
    Contacts(Vec<crate::model::Contact>),
}

/// The open conversation's state that message updates and contact changes
/// write to.
pub(super) struct OpenTranscript<'a> {
    pub(super) active_chat: Option<&'a str>,
    pub(super) ids: &'a [String],
    pub(super) snapshots: &'a mut std::collections::HashMap<String, crate::model::Message>,
    pub(super) editable: &'a mut std::collections::HashMap<String, String>,
    pub(super) contacts: &'a mut std::collections::HashMap<String, crate::model::Contact>,
    pub(super) pending: &'a mut PendingTranscript,
}

/// Applies one change from a backend batch and marks what the end of the
/// batch has to redraw. Returns whether a message of the open window changed.
pub(super) fn absorb_transcript_change(
    open: &mut OpenTranscript<'_>,
    change: TranscriptChange,
) -> bool {
    match change {
        TranscriptChange::Message(message) => {
            let changed =
                absorb_message_update(open.active_chat, open.snapshots, open.editable, *message);
            if changed {
                open.pending.mark();
            }
            changed
        }
        // An empty list clears contacts on logout; otherwise the backend
        // sends the full set or single updates.
        TranscriptChange::Contacts(contacts) => {
            if contacts_touch_window(open.ids, open.snapshots, &contacts) {
                open.pending.mark();
            }
            if contacts.is_empty() {
                open.contacts.clear();
            }
            open.contacts.extend(
                contacts
                    .into_iter()
                    .map(|contact| (contact.id.clone(), contact)),
            );
            false
        }
    }
}

/// Whether someone else's messages in the open window show `id`'s avatar.
pub(super) fn sender_in_window(
    ids: &[String],
    snapshots: &std::collections::HashMap<String, crate::model::Message>,
    id: &str,
) -> bool {
    ids.iter()
        .filter_map(|known| snapshots.get(known))
        .any(|message| !message.from_me && message.sender == id)
}

/// Stores an update to a message of the open window. Returns whether it
/// changed the window; updates for other chats or unseen rows are ignored.
fn absorb_message_update(
    active_chat: Option<&str>,
    snapshots: &mut std::collections::HashMap<String, crate::model::Message>,
    editable: &mut std::collections::HashMap<String, String>,
    message: crate::model::Message,
) -> bool {
    if active_chat != Some(message.chat.as_str()) || !snapshots.contains_key(&message.id) {
        return false;
    }
    match editable_text(&message) {
        Some(text) => {
            editable.insert(message.id.clone(), text);
        }
        None => {
            editable.remove(&message.id);
        }
    }
    snapshots.insert(message.id.clone(), message);
    true
}

/// Whether new contact details can change names in the open window.
fn contacts_touch_window(
    ids: &[String],
    snapshots: &std::collections::HashMap<String, crate::model::Message>,
    contacts: &[crate::model::Contact],
) -> bool {
    if ids.is_empty() {
        return false;
    }
    if contacts.is_empty() {
        return true;
    }
    let changed = contacts
        .iter()
        .map(|contact| contact.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    ids.iter()
        .filter_map(|id| snapshots.get(id))
        .any(|message| {
            (!message.from_me && changed.contains(message.sender.as_str()))
                || message.quoted.as_ref().is_some_and(|quote| {
                    changed.contains(quote.sender.as_str())
                        || quote
                            .mentions
                            .iter()
                            .any(|mention| changed.contains(mention.id.as_str()))
                })
                || message
                    .mentions
                    .iter()
                    .any(|mention| changed.contains(mention.id.as_str()))
        })
}
