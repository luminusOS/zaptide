use super::NativeApplication;
use crate::backend::{BanReason, LinkStatus};
use crate::i18n::gettext;
use gtk4 as gtk;

fn ban_reason_text(reason: BanReason) -> String {
    match reason {
        BanReason::SentToTooManyPeople => {
            gettext("Too many messages were sent to people who do not have you in their contacts.")
        }
        BanReason::BlockedByUsers => gettext("Too many people blocked this account."),
        BanReason::CreatedTooManyGroups => gettext(
            "Too many groups were created with people who do not have you in their contacts.",
        ),
        BanReason::SentTooManySameMessage => {
            gettext("The same message was sent to too many people.")
        }
        BanReason::BroadcastList => gettext("Too many messages were sent to a broadcast list."),
        BanReason::Other => gettext("WhatsApp reported a possible terms of service violation."),
    }
}

fn temporary_ban_body(reason: BanReason, until: Option<i64>) -> String {
    let reason_text = ban_reason_text(reason);
    let kept = gettext("Your local chats have been kept.");
    match until
        .map(crate::util::moment_stamp)
        .filter(|stamp| !stamp.is_empty())
    {
        Some(stamp) => format!(
            "{} {} {}",
            gettext("WhatsApp temporarily banned this account until {time}.")
                .replace("{time}", &stamp),
            reason_text,
            kept
        ),
        None => format!(
            "{} {} {}",
            gettext("WhatsApp temporarily banned this account."),
            reason_text,
            kept
        ),
    }
}

pub(super) fn connection_banner_title(link: &LinkStatus) -> Option<String> {
    match link {
        LinkStatus::Disconnected { .. } | LinkStatus::Failed(_) => Some(gettext("Connection lost")),
        LinkStatus::AccountLocked => Some(gettext(
            "Account locked. Check WhatsApp on your phone, then reconnect.",
        )),
        LinkStatus::TemporarilyBanned { until, .. } => Some(
            match until
                .map(crate::util::moment_stamp)
                .filter(|stamp| !stamp.is_empty())
            {
                Some(stamp) => {
                    gettext("Account temporarily banned until {time}").replace("{time}", &stamp)
                }
                None => gettext("Account temporarily banned"),
            },
        ),
        _ => None,
    }
}

pub(super) fn link_page(link: &LinkStatus) -> (String, String) {
    match link {
        LinkStatus::Starting => (
            gettext("Starting ZapTide"),
            gettext("Preparing WhatsApp connection."),
        ),
        // The code itself is shown large below the text, with a copy button.
        LinkStatus::Unlinked {
            pair_code: Some(_), ..
        } => (
            gettext("Enter code on your phone"),
            gettext(
                "In WhatsApp on your phone, open Linked devices, tap Link a device, then Link with phone number instead, and enter this code.",
            ),
        ),
        LinkStatus::Unlinked { pairing_phone, .. } if pairing_phone.is_some() => (
            gettext("Requesting pairing code"),
            gettext("Waiting for WhatsApp to provide a pairing code."),
        ),
        LinkStatus::Unlinked { qr: Some(_), .. } => (
            gettext("Link this computer"),
            gettext("Open WhatsApp, choose Linked devices, then scan the QR code."),
        ),
        LinkStatus::Unlinked { .. } => (
            gettext("Link this computer"),
            gettext("Waiting for WhatsApp to provide a QR code."),
        ),
        LinkStatus::Connecting => (
            gettext("Connecting"),
            gettext("Completing WhatsApp linking."),
        ),
        LinkStatus::Connected => (gettext("Connected"), gettext("Loading your chats.")),
        LinkStatus::Disconnected { .. } => (
            gettext("Reconnecting"),
            gettext("Connection lost. ZapTide is reconnecting automatically."),
        ),
        LinkStatus::LoggedOut => (
            gettext("Phone unlinked this computer"),
            gettext("Requesting a new WhatsApp link code."),
        ),
        LinkStatus::AccountLocked => (
            gettext("Account locked"),
            gettext(
                "WhatsApp locked this account. Your local chats have been kept. Check WhatsApp on your phone to unlock it, then reconnect.",
            ),
        ),
        LinkStatus::TemporarilyBanned { reason, until } => (
            gettext("Account temporarily banned"),
            temporary_ban_body(*reason, *until),
        ),
        LinkStatus::Failed(_) => (
            gettext("ZapTide needs attention"),
            gettext("WhatsApp connection could not start. Check the desktop log for details."),
        ),
    }
}

pub(super) fn qr_texture(qr: &str) -> Option<gtk::gdk::Texture> {
    const QUIET: usize = 4;
    // GtkPicture shows the texture at its pixel size; keep it near 264 px.
    const SIDE: usize = 264;
    let code = qrcode::QrCode::new(qr.as_bytes()).ok()?;
    let width = code.width();
    let module = (SIDE / (width + 2 * QUIET)).max(2);
    let side = (width + 2 * QUIET) * module;
    let mut image = image::RgbaImage::from_pixel(side as u32, side as u32, image::Rgba([255; 4]));
    for (index, color) in code.to_colors().into_iter().enumerate() {
        if color != qrcode::Color::Dark {
            continue;
        }
        let x0 = (index % width + QUIET) * module;
        let y0 = (index / width + QUIET) * module;
        for y in y0..y0 + module {
            for x in x0..x0 + module {
                image.put_pixel(x as u32, y as u32, image::Rgba([0, 0, 0, 255]));
            }
        }
    }
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .ok()?;
    gtk::gdk::Texture::from_bytes(&gtk::glib::Bytes::from_owned(encoded.into_inner())).ok()
}

impl NativeApplication {
    pub(super) fn is_linked(&self) -> bool {
        account_is_linked(&self.link, self.account_known)
    }

    pub(super) fn pair_code(&self) -> Option<&str> {
        match &self.link {
            LinkStatus::Unlinked {
                pair_code: Some(code),
                ..
            } => Some(code),
            _ => None,
        }
    }

    pub(super) fn pairing_requested(&self) -> bool {
        matches!(
            self.link,
            LinkStatus::Unlinked {
                pairing_phone: Some(_),
                ..
            }
        )
    }

    /// The link page is waiting on WhatsApp rather than on the user.
    pub(super) fn link_busy(&self) -> bool {
        match &self.link {
            LinkStatus::Starting | LinkStatus::Connecting | LinkStatus::Connected => true,
            LinkStatus::Unlinked { qr, pair_code, .. } => {
                pair_code.is_none()
                    && (self.pairing_requested() || (qr.is_none() && !self.phone_linking))
            }
            _ => false,
        }
    }
}

fn account_is_linked(link: &LinkStatus, account_known: bool) -> bool {
    !matches!(link, LinkStatus::LoggedOut | LinkStatus::Unlinked { .. })
        && (account_known || matches!(link, LinkStatus::Connected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_connection_stays_on_link_page() {
        assert!(!account_is_linked(&LinkStatus::Connecting, false));
        assert!(!account_is_linked(
            &LinkStatus::Disconnected {
                reason: String::new()
            },
            false
        ));
    }

    #[test]
    fn known_account_remains_available_offline() {
        assert!(account_is_linked(&LinkStatus::Connecting, true));
        assert!(account_is_linked(
            &LinkStatus::Disconnected {
                reason: String::new()
            },
            true
        ));
        assert!(account_is_linked(&LinkStatus::Connected, false));
        assert!(!account_is_linked(&LinkStatus::LoggedOut, true));
        assert!(account_is_linked(&LinkStatus::AccountLocked, true));
        assert!(!account_is_linked(&LinkStatus::AccountLocked, false));
        assert!(account_is_linked(
            &LinkStatus::TemporarilyBanned {
                reason: BanReason::Other,
                until: None,
            },
            true
        ));
        assert!(!account_is_linked(
            &LinkStatus::TemporarilyBanned {
                reason: BanReason::Other,
                until: None,
            },
            false
        ));
        assert!(!account_is_linked(
            &LinkStatus::Unlinked {
                qr: Some("synthetic".into()),
                pair_code: None,
                pairing_phone: None,
            },
            true
        ));
    }

    #[test]
    fn account_lock_and_temporary_ban_describe_restriction_and_keep_chats() {
        let (title, body) = link_page(&LinkStatus::AccountLocked);
        assert_eq!(title, "Account locked");
        assert!(body.contains("local chats have been kept"));
        assert!(
            connection_banner_title(&LinkStatus::AccountLocked)
                .expect("banner")
                .contains("Account locked")
        );

        let until = crate::util::now() + 3_600;
        let ban = LinkStatus::TemporarilyBanned {
            reason: BanReason::SentToTooManyPeople,
            until: Some(until),
        };
        let (title, body) = link_page(&ban);
        assert_eq!(title, "Account temporarily banned");
        assert!(body.contains("local chats have been kept"));
        assert!(body.contains("contacts"));
        let stamp = crate::util::moment_stamp(until);
        assert!(body.contains(&stamp));
        assert!(
            connection_banner_title(&ban)
                .expect("banner")
                .contains(&stamp)
        );
    }
}
