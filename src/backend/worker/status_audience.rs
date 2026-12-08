//! Who receives a status update, and the privacy choice behind it.
//!
//! The server does not apply the account's status privacy to a send: it
//! delivers to the explicit recipient list it is given. The list is therefore
//! built here, from saved contacts unless the user chose otherwise, and
//! blocked numbers are removed right before sending.

use std::collections::{BTreeSet, HashMap};

use whatsapp_rust::StatusPrivacySetting;

use super::*;
use crate::model::status::{StatusAudience, StatusPrivacy, StatusPrivacyMode};

const PRIVACY_META: &str = "status_privacy";

type PhonePrivacy = wa::sync_action_value::StatusPrivacyAction;

/// The phone's status privacy as one of our choices.
fn privacy_from_phone(action: &PhonePrivacy) -> StatusPrivacy {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;

    let only = |ids: Vec<String>| StatusPrivacy {
        mode: StatusPrivacyMode::Only,
        only: ids,
        ..Default::default()
    };
    match action.mode.and_then(|mode| mode.as_known()) {
        Some(Mode::CONTACTS) => StatusPrivacy::default(),
        Some(Mode::DENY_LIST) => StatusPrivacy {
            mode: StatusPrivacyMode::Except,
            except: action.user_jid.clone(),
            ..Default::default()
        },
        Some(Mode::ALLOW_LIST) => only(action.user_jid.clone()),
        Some(Mode::CUSTOM_LIST) => only(
            action
                .custom_lists
                .iter()
                .filter(|list| list.is_selected == Some(true))
                .flat_map(|list| list.user_jid.iter().cloned())
                .collect(),
        ),
        // Close friends and modes added later carry no list we can read.
        // Sharing with nobody makes the user choose instead of widening the
        // audience behind their back.
        _ => only(Vec::new()),
    }
}

/// `recipients` minus the blocked ids, whichever address each was blocked by.
fn without_blocked(
    recipients: Vec<String>,
    blocked: &[Jid],
    lid_to_pn: &HashMap<String, String>,
) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for jid in blocked {
        ids.insert(jid.to_non_ad_string());
        if jid.is_lid()
            && let Some(pn) = lid_to_pn.get(jid.user_base())
        {
            ids.insert(format!("{pn}@s.whatsapp.net"));
        }
    }
    recipients
        .into_iter()
        .filter(|id| !ids.contains(id))
        .collect()
}

/// The final recipient list of a post. A blocklist that cannot be read fails
/// the post: sending unfiltered could reach someone who was blocked.
pub(super) async fn post_recipients(
    client: &Client,
    audience: Vec<String>,
    lid_to_pn: &HashMap<String, String>,
) -> Result<(Vec<String>, Vec<Jid>), String> {
    let blocked: Vec<Jid> = match client.blocking().get_blocklist().await {
        Ok(entries) => entries.into_iter().map(|entry| entry.jid).collect(),
        Err(_) => {
            log::warn!("status not sent: the blocklist could not be read");
            return Err("The status could not be posted".to_owned());
        }
    };
    let audience = without_blocked(audience, &blocked, lid_to_pn);
    let jids: Vec<Jid> = audience
        .iter()
        .filter_map(|id| Worker::jid_of(id))
        .collect();
    if jids.is_empty() {
        return Err("No contacts to share the status with".to_owned());
    }
    Ok((audience, jids))
}

impl Worker {
    /// Canonical, deduplicated ids of other people; groups, channels and our
    /// own addresses never receive a status.
    fn status_people<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
        ids.into_iter()
            .map(|id| self.canonical_str(id))
            .filter(|id| {
                !self.is_me(id) && Self::jid_of(id).is_some_and(|jid| jid.is_pn() || jid.is_lid())
            })
            .collect()
    }

    /// Contacts saved in the account's address book. A name is not enough:
    /// history names chats with people who were never saved.
    pub(super) fn saved_status_contacts(&self) -> BTreeSet<String> {
        self.status_people(self.identity.address_book.iter().map(String::as_str))
    }

    /// Who gets a status, before blocked numbers are removed, and the privacy
    /// setting WhatsApp is told about.
    pub(super) fn status_recipients(
        &self,
        audience: &StatusAudience,
    ) -> (Vec<String>, StatusPrivacySetting) {
        let (ids, privacy) = match audience {
            // An explicit list as far as WhatsApp is concerned.
            StatusAudience::Public => (
                self.status_people(self.identity.contacts.keys().map(String::as_str)),
                StatusPrivacySetting::AllowList,
            ),
            StatusAudience::Contacts => {
                (self.saved_status_contacts(), StatusPrivacySetting::Contacts)
            }
            StatusAudience::Except(excluded) => {
                // The same person may be listed by phone number and by LID.
                let excluded = self.status_people(excluded.iter().map(String::as_str));
                let mut ids = self.saved_status_contacts();
                ids.retain(|id| !excluded.contains(id));
                (ids, StatusPrivacySetting::DenyList)
            }
            StatusAudience::Only(allowed) => (
                self.status_people(allowed.iter().map(String::as_str)),
                StatusPrivacySetting::AllowList,
            ),
        };
        (ids.into_iter().collect(), privacy)
    }

    /// The choice saved here, else the phone's, else saved contacts.
    fn effective_status_privacy(&self, phone: Option<&PhonePrivacy>) -> StatusPrivacy {
        let saved = self
            .archive
            .meta(PRIVACY_META)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<StatusPrivacy>(&json).ok());
        let mut privacy = saved
            .or_else(|| phone.map(privacy_from_phone))
            .unwrap_or_default();
        for list in [&mut privacy.except, &mut privacy.only] {
            *list = self
                .status_people(list.iter().map(String::as_str))
                .into_iter()
                .collect();
        }
        privacy
    }

    pub(super) fn emit_status_privacy(&self) {
        let phone = self
            .client
            .as_ref()
            .and_then(|client| client.status().audience());
        self.emit_status_privacy_from(phone.as_deref());
    }

    pub(super) fn emit_status_privacy_from(&self, phone: Option<&PhonePrivacy>) {
        self.emit(Event::StatusPrivacy(self.effective_status_privacy(phone)));
    }

    /// Keeps the choice in the encrypted archive, which unlinking clears.
    pub(super) fn set_status_privacy(&mut self, privacy: StatusPrivacy) {
        let stored = serde_json::to_string(&privacy)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                self.archive
                    .set_meta(PRIVACY_META, &json)
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = stored {
            log::warn!("status privacy could not be saved: {error}");
        }
        self.emit_status_privacy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANN: &str = "15550001000@s.whatsapp.net";
    const BOB: &str = "15550002222@s.whatsapp.net";
    const STRANGER: &str = "15550003333@s.whatsapp.net";

    fn contact(id: &str, full_name: Option<&str>) -> Contact {
        Contact {
            id: id.to_owned(),
            full_name: full_name.map(str::to_owned),
            push_name: Some("Push".to_owned()),
        }
    }

    fn worker_with_contacts() -> Worker {
        let (mut worker, _events, _inbox, _wa) = super::super::tests::worker();
        for entry in [
            contact(ANN, Some("Ann")),
            contact(BOB, Some("Bob")),
            // Named by history, but never saved.
            contact(STRANGER, Some("@stranger")),
        ] {
            worker.identity.contacts.insert(entry.id.clone(), entry);
        }
        for id in [ANN, BOB] {
            worker.identity.address_book.insert(id.to_owned());
        }
        worker
            .identity
            .lid_to_pn
            .insert("700".to_owned(), "15550002222".to_owned());
        worker
    }

    #[test]
    fn only_public_reaches_people_who_are_not_saved() {
        let worker = worker_with_contacts();
        let (saved, _) = worker.status_recipients(&StatusAudience::Contacts);
        assert_eq!(saved, [ANN, BOB]);
        let (known, _) = worker.status_recipients(&StatusAudience::Public);
        assert_eq!(known, [ANN, BOB, STRANGER]);
    }

    #[test]
    fn an_exclusion_by_lid_covers_the_phone_number() {
        let worker = worker_with_contacts();
        let (ids, _) =
            worker.status_recipients(&StatusAudience::Except(vec!["700@lid".to_owned()]));
        assert_eq!(ids, [ANN]);
        let (ids, _) = worker.status_recipients(&StatusAudience::Only(vec![
            "700@lid".to_owned(),
            BOB.to_owned(),
        ]));
        assert_eq!(ids, [BOB]);
    }

    #[test]
    fn blocked_people_are_removed_whichever_address_was_blocked() {
        let lids = HashMap::from([("700".to_owned(), "15550002222".to_owned())]);
        let blocked: Vec<Jid> = vec!["700@lid".parse().unwrap()];
        let left = without_blocked(vec![ANN.to_owned(), BOB.to_owned()], &blocked, &lids);
        assert_eq!(left, [ANN]);
    }
}
