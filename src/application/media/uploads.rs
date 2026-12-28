//! Files still on their way out, shown in their chat until the message exists.

use crate::model::Message;

use super::NativeApplication;

pub(super) struct Upload {
    message: Message,
    percent: u8,
}

/// Progress of whichever of these messages is still uploading.
pub(super) fn percent_of<'a>(
    uploads: &[Upload],
    mut ids: impl Iterator<Item = &'a str>,
) -> Option<u8> {
    ids.find_map(|id| {
        uploads
            .iter()
            .find(|upload| upload.message.id == id)
            .map(|upload| upload.percent)
    })
}

impl NativeApplication {
    /// Rows for the open chat's uploads that have no message yet.
    pub(super) fn upload_previews(&self) -> Vec<Message> {
        self.uploads
            .iter()
            .filter(|upload| {
                self.open_chat.active_chat.as_deref() == Some(upload.message.chat.as_str())
                    && !self.open_chat.message_ids.contains(&upload.message.id)
            })
            .map(|upload| upload.message.clone())
            .collect()
    }

    pub(super) fn upload_started(&mut self, message: Message) {
        let open = self.open_chat.active_chat.as_deref() == Some(message.chat.as_str());
        self.uploads.push(Upload {
            message,
            percent: 0,
        });
        if open {
            self.rebuild_message_rows(true);
        }
    }

    pub(super) fn upload_progress(&mut self, chat: &str, id: &str, percent: u8) {
        let Some(upload) = self
            .uploads
            .iter_mut()
            .find(|upload| upload.message.id == id)
        else {
            return;
        };
        upload.percent = percent;
        if self.open_chat.active_chat.as_deref() == Some(chat) {
            self.open_chat.pending_transcript.mark_rows();
        }
    }

    pub(super) fn upload_ended(&mut self, chat: &str, id: &str) {
        self.uploads.retain(|upload| upload.message.id != id);
        if self.open_chat.active_chat.as_deref() == Some(chat) {
            self.rebuild_message_rows(false);
        }
    }
}
