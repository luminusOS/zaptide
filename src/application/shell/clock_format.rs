//! Following the desktop's 12-hour or 24-hour clock.

use ashpd::desktop::settings::Settings;
use futures_util::StreamExt;
use gtk4 as gtk;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::{AppSender, Input, NativeApplication, link_page};
use crate::util::ClockFormat;

const NAMESPACE: &str = "org.gnome.desktop.interface";
const KEY: &str = "clock-format";

/// Sends `Input::ClockFormatChanged` with the desktop's format and again when
/// it changes. Read through the settings portal, since GSettings inside a
/// Flatpak does not see the desktop's value. Without the portal or the setting
/// nothing is sent and times keep 24 hours. Aborting the returned task also
/// ends the portal subscription.
pub(super) fn watch(sender: AppSender) -> gtk::glib::JoinHandle<()> {
    let (formats, mut changes) = unbounded_channel();
    crate::portal::spawn(async move {
        tokio::select! {
            () = formats.closed() => {}
            result = forward(&formats) => if let Err(error) = result {
                log::debug!("desktop clock format unavailable: {error}");
            },
        }
    });
    gtk::glib::spawn_future_local(async move {
        while let Some(format) = changes.recv().await {
            sender.input(Input::ClockFormatChanged(format));
        }
    })
}

async fn forward(formats: &UnboundedSender<ClockFormat>) -> ashpd::Result<()> {
    let settings = Settings::new().await?;
    // Subscribed before the first read, so a change that lands while the
    // read is in flight is delivered after it and wins.
    let mut changes = Box::pin(
        settings
            .receive_setting_changed_with_args::<String>(NAMESPACE, KEY)
            .await?,
    );
    match settings.read::<String>(NAMESPACE, KEY).await {
        Ok(value) => {
            let _ = formats.send(ClockFormat::from_setting(&value));
        }
        Err(error) => log::debug!("desktop clock format unavailable: {error}"),
    }
    while let Some(change) = changes.next().await {
        match change {
            Ok(value) => {
                let _ = formats.send(ClockFormat::from_setting(&value));
            }
            Err(error) => log::debug!("ignored a desktop clock format: {error}"),
        }
    }
    Ok(())
}

impl NativeApplication {
    /// Rewrites the times on screen in place, keeping scroll positions and
    /// focus. The header follows with every update.
    pub(super) fn clock_format_changed(&mut self, format: ClockFormat) {
        // The end of a temporary ban is part of the stored status text.
        let shows_link_status = self.status == link_page(&self.link).1;
        if !crate::util::set_clock_format(format) {
            return;
        }
        if shows_link_status {
            self.status = link_page(&self.link).1;
        }
        self.refresh_message_rows_in_place();
        self.refresh_call_times();
        self.status_ui.refresh_times();
        if let Some(viewer) = &self.status_viewer {
            viewer.refresh_time();
        }
    }
}
