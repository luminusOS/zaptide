//! High definition copies of photos in the open conversation.

use gettextrs::gettext;

use crate::model::HdCopy;
use crate::settings::AttachmentCategory;

use super::NativeApplication;

/// What a row's HD button offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HdOffer {
    /// Standard message ids whose HD copy is not on disk yet.
    pub(super) messages: Vec<String>,
    pub(super) size: u64,
    pub(super) downloading: bool,
}

/// One offer for a photo, or for every photo of an album.
pub(super) fn hd_offer<'a>(
    messages: impl Iterator<Item = &'a str>,
    copies: &std::collections::HashMap<String, HdCopy>,
    downloading: &std::collections::HashSet<String>,
) -> Option<HdOffer> {
    let mut offer = HdOffer {
        messages: Vec::new(),
        size: 0,
        downloading: false,
    };
    for id in messages {
        if let Some(copy) = copies.get(id).filter(|copy| !copy.downloaded) {
            offer.messages.push(id.to_owned());
            offer.size = offer.size.saturating_add(copy.size);
            offer.downloading |= downloading.contains(&copy.id);
        }
    }
    (!offer.messages.is_empty()).then_some(offer)
}

impl NativeApplication {
    pub(super) fn auto_downloads_hd(&self) -> bool {
        self.settings.auto_download_hd
            && self
                .settings
                .auto_download_enabled(AttachmentCategory::Images)
    }

    pub(super) fn hd_copy_known(&mut self, chat: &str, message: String, copy: HdCopy) {
        if self.open_chat.active_chat.as_deref() != Some(chat) {
            return;
        }
        if copy.downloaded {
            self.open_chat.hd_downloading.remove(&copy.id);
        }
        if self.open_chat.hd_copies.get(&message) != Some(&copy) {
            self.open_chat.hd_copies.insert(message, copy);
            self.open_chat.pending_transcript.mark_rows();
        }
    }

    pub(super) fn hd_arrived(&mut self, chat: String, id: String) {
        if !self.auto_downloads_hd() {
            return;
        }
        let Some(backend) = &self.backend else {
            return;
        };
        if self.open_chat.active_chat.as_deref() == Some(chat.as_str()) {
            self.open_chat.hd_downloading.insert(id.clone());
            self.open_chat.pending_transcript.mark_rows();
        }
        backend.send(crate::backend::Command::Download { chat, message: id });
    }

    pub(super) fn download_hd(&mut self, messages: &[String]) {
        let (Some(chat), Some(backend)) = (&self.open_chat.active_chat, &self.backend) else {
            return;
        };
        let mut started = false;
        for message in messages {
            if let Some(copy) = self.open_chat.hd_copies.get(message)
                && !copy.downloaded
                && self.open_chat.hd_downloading.insert(copy.id.clone())
            {
                backend.send(crate::backend::Command::Download {
                    chat: chat.clone(),
                    message: copy.id.clone(),
                });
                started = true;
            }
        }
        if started {
            self.rebuild_message_rows(false);
        }
    }

    /// Whether the finished download was an HD copy. The new file reaches the
    /// transcript as an update of the standard photo.
    pub(super) fn hd_completed(
        &mut self,
        id: &str,
        result: &Result<std::path::PathBuf, crate::backend::DownloadFailure>,
    ) -> bool {
        if !self.open_chat.hd_copies.values().any(|copy| copy.id == id) {
            return false;
        }
        self.open_chat.hd_downloading.remove(id);
        if result.is_err() {
            let message = gettext("The HD photo could not be downloaded");
            self.status = message.clone();
            self.toast(&message);
        }
        self.rebuild_message_rows(false);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_album_offers_only_the_copies_still_missing() {
        let copy = |id: &str, downloaded| HdCopy {
            id: id.into(),
            size: 10,
            downloaded,
        };
        let copies = std::collections::HashMap::from([
            ("first".to_owned(), copy("first-hd", false)),
            ("second".to_owned(), copy("second-hd", true)),
        ]);
        let downloading = std::collections::HashSet::from(["first-hd".to_owned()]);
        let offer = hd_offer(
            ["first", "second", "plain"].into_iter(),
            &copies,
            &downloading,
        )
        .unwrap();
        assert_eq!(offer.messages, ["first"]);
        assert_eq!(offer.size, 10);
        assert!(offer.downloading);
        assert!(hd_offer(["second"].into_iter(), &copies, &downloading).is_none());
    }
}
