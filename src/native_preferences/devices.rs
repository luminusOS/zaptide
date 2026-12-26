use super::{PreferenceChange, PreferenceChangeSink, gettext};
use crate::audio::devices::AudioDevices;
use crate::model::MediaDevice;
use crate::settings::CallDevices;
use gtk4::{gio, glib};
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn add(
    page: &libadwaita::PreferencesPage,
    devices: &CallDevices,
    sink: &PreferenceChangeSink,
) {
    let group = libadwaita::PreferencesGroup::new();
    group.set_title(&gettext("Audio and video"));
    group.set_description(Some(&gettext(
        "Changes apply to the next call or voice message. The speaker is used only for calls.",
    )));
    page.add(&group);
    let microphone = DeviceRow::new(
        &group,
        &gettext("Microphone"),
        devices.microphone.clone(),
        sink,
        PreferenceChange::SetMicrophone,
    );
    let speaker = DeviceRow::new(
        &group,
        &gettext("Speaker"),
        devices.speaker.clone(),
        sink,
        PreferenceChange::SetSpeaker,
    );
    let scan = gio::spawn_blocking(AudioDevices::discover);
    glib::spawn_future_local(async move {
        if let Ok(audio) = scan.await {
            microphone.update(&audio.microphones);
            speaker.update(&audio.speakers);
        }
    });
}

struct DeviceRow {
    row: glib::WeakRef<libadwaita::ComboRow>,
    names: Rc<RefCell<Vec<Option<String>>>>,
}

impl DeviceRow {
    fn new(
        group: &libadwaita::PreferencesGroup,
        title: &str,
        saved: Option<String>,
        sink: &PreferenceChangeSink,
        change: fn(Option<String>) -> PreferenceChange,
    ) -> Self {
        let row = libadwaita::ComboRow::new();
        row.set_title(title);
        row.set_use_subtitle(true);
        group.add(&row);
        let names = Rc::new(RefCell::new(Vec::new()));
        let choice = Self {
            row: row.downgrade(),
            names: names.clone(),
        };
        choice.populate(&row, saved, None);
        let sink = sink.clone();
        row.connect_selected_notify(move |row| {
            let name = names.borrow().get(row.selected() as usize).cloned();
            if let Some(name) = name {
                sink.push(change(name));
            }
        });
        choice
    }

    fn update(&self, devices: &[MediaDevice]) {
        if let Some(row) = self.row.upgrade() {
            let saved = self
                .names
                .borrow()
                .get(row.selected() as usize)
                .cloned()
                .flatten();
            self.populate(&row, saved, Some(devices));
        }
    }

    fn populate(
        &self,
        row: &libadwaita::ComboRow,
        saved: Option<String>,
        devices: Option<&[MediaDevice]>,
    ) {
        let labels =
            gtk4::StringList::new(&[&crate::i18n::pgettext("media device", "System default")]);
        let mut names = vec![None];
        for device in devices.unwrap_or_default() {
            labels.append(&device.label);
            names.push(Some(device.name.clone()));
        }
        let selected = names
            .iter()
            .position(|name| name == &saved)
            .unwrap_or_else(|| {
                let name = saved.as_deref().unwrap_or_default();
                if devices.is_some() {
                    labels.append(&gettext("{device} (not connected)").replace("{device}", name));
                } else {
                    labels.append(name);
                }
                names.push(saved);
                names.len() - 1
            });
        // Changing the model can emit selected twice. Neither is a user edit.
        self.names.borrow_mut().clear();
        row.set_model(Some(&labels));
        row.set_selected(selected as u32);
        *self.names.borrow_mut() = names;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a display"]
    fn device_rows_keep_disconnected_choices_and_emit_only_user_edits() {
        libadwaita::init().unwrap();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let sink = PreferenceChangeSink {
            changes: changes.clone(),
            errors: Default::default(),
            on_change: Rc::new(|| {}),
        };
        let group = libadwaita::PreferencesGroup::new();
        let choice = DeviceRow::new(
            &group,
            "Microphone",
            Some("usb.mic".into()),
            &sink,
            PreferenceChange::SetMicrophone,
        );
        let row = choice.row.upgrade().unwrap();
        assert!(row.is_focusable());
        choice.update(&[]);
        let labels = row.model().unwrap().downcast::<gtk4::StringList>().unwrap();
        assert_eq!(labels.string(0).as_deref(), Some("System default"));
        assert_eq!(
            labels.string(row.selected()).as_deref(),
            Some("usb.mic (not connected)")
        );
        let microphones = [
            MediaDevice {
                name: "headset".into(),
                label: "Headset".into(),
            },
            MediaDevice {
                name: "usb.mic".into(),
                label: "USB".into(),
            },
        ];
        choice.update(&microphones);
        assert_eq!(row.selected(), 2);
        assert!(changes.borrow().is_empty());
        row.set_selected(1);
        choice.update(&microphones);
        assert_eq!(row.selected(), 1);
        row.set_selected(0);
        assert_eq!(
            *changes.borrow(),
            [
                PreferenceChange::SetMicrophone(Some("headset".into())),
                PreferenceChange::SetMicrophone(None)
            ]
        );
        drop(group);
        drop(row);
        choice.update(&microphones);
        assert!(choice.row.upgrade().is_none());
    }
}
