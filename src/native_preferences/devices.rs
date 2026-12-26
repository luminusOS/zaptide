use super::{PreferenceChange, PreferenceChangeSink, gettext};
use crate::audio::devices::AudioDevices;
use crate::calls::MediaError;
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
    let camera = DeviceRow::new(
        &group,
        &gettext("Camera"),
        devices.camera.clone(),
        sink,
        PreferenceChange::SetCamera,
    );
    add_camera_search(&group, camera, crate::calls::discover_cameras);
    let scan = gio::spawn_blocking(AudioDevices::discover);
    glib::spawn_future_local(async move {
        if let Ok(audio) = scan.await {
            microphone.update(&audio.microphones);
            speaker.update(&audio.speakers);
        }
    });
}

fn add_camera_search(
    group: &libadwaita::PreferencesGroup,
    camera: DeviceRow,
    discover: impl Fn() -> Result<Vec<MediaDevice>, MediaError> + Clone + Send + 'static,
) -> (gtk4::Button, gtk4::Label) {
    let find = gtk4::Button::builder()
        .label(gettext("Find Cameras…"))
        .valign(gtk4::Align::Center)
        .build();
    let status = gtk4::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .visible(false)
        .css_classes(["dim-label"])
        .build();
    status.set_accessible_role(gtk4::AccessibleRole::Status);
    group.add(&status);
    camera.row.upgrade().unwrap().add_suffix(&find);
    let message = status.downgrade();
    find.connect_clicked(move |button| {
        let Some(status) = message.upgrade() else {
            return;
        };
        button.set_sensitive(false);
        status.set_label(&gettext("Looking for cameras…"));
        status.set_visible(true);
        let scan = gio::spawn_blocking(discover.clone());
        let camera = camera.clone();
        let message = message.clone();
        let button = button.downgrade();
        glib::spawn_future_local(async move {
            let result = scan.await.unwrap_or(Err(MediaError::CameraPortal));
            let (Some(button), Some(status)) = (button.upgrade(), message.upgrade()) else {
                return;
            };
            button.set_sensitive(true);
            let error = match result {
                Ok(devices) if !devices.is_empty() => {
                    camera.update(&devices);
                    status.set_visible(false);
                    return;
                }
                Ok(_) | Err(MediaError::NoCamera) => {
                    camera.update(&[]);
                    MediaError::NoCamera
                }
                Err(error) => error,
            };
            status.set_label(&error.to_string());
            status.announce(
                &status.label(),
                gtk4::AccessibleAnnouncementPriority::Medium,
            );
        });
    });
    (find, status)
}

#[derive(Clone)]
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
        row.set_use_markup(false);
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
        let available = devices.unwrap_or_default();
        for device in available {
            if available
                .iter()
                .any(|other| other.label == device.label && other.name != device.name)
            {
                labels.append(&format!("{} ({})", device.label, device.name));
            } else {
                labels.append(&device.label);
            }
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
    fn camera_search_requires_a_click_and_can_retry_after_denial() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        libadwaita::init().unwrap();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let sink = PreferenceChangeSink {
            changes: changes.clone(),
            errors: Default::default(),
            on_change: Rc::new(|| {}),
        };
        let group = libadwaita::PreferencesGroup::new();
        let camera = DeviceRow::new(&group, "Camera", None, &sink, PreferenceChange::SetCamera);
        let row = camera.row.upgrade().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let (find, status) = add_camera_search(&group, camera, move || {
            match count.fetch_add(1, Ordering::SeqCst) {
                0 => Err(crate::calls::MediaError::CameraDenied),
                1 => Ok(vec![
                    MediaDevice {
                        name: "usb.camera".into(),
                        label: "Desk camera".into(),
                    },
                    MediaDevice {
                        name: "other.camera".into(),
                        label: "Desk camera".into(),
                    },
                ]),
                _ => Err(crate::calls::MediaError::NoCamera),
            }
        });
        let window = gtk4::Window::builder()
            .child(&group)
            .default_width(360)
            .build();
        window.present();
        let context = glib::MainContext::default();
        while context.iteration(false) {}
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        assert_eq!(row.model().unwrap().n_items(), 1);
        assert!(find.is_sensitive() && find.grab_focus());
        let search = || {
            find.emit_clicked();
            assert!(!find.is_sensitive());
            context.block_on(async {
                let start = std::time::Instant::now();
                while !find.is_sensitive() {
                    assert!(start.elapsed().as_secs() < 5);
                    glib::timeout_future(std::time::Duration::from_millis(10)).await;
                }
            });
        };
        search();
        assert_eq!(status.label(), "Camera access was denied");
        assert!(changes.borrow().is_empty());
        search();
        assert!(!status.is_visible());
        assert_eq!(row.model().unwrap().n_items(), 3);
        let choices = row.model().unwrap().downcast::<gtk4::StringList>().unwrap();
        assert_ne!(choices.string(1), choices.string(2));
        row.set_selected(1);
        search();
        assert_eq!(status.label(), "No camera is available");
        assert_eq!(row.selected(), 1);
        assert_eq!(
            row.subtitle().as_deref(),
            Some("usb.camera (not connected)")
        );
        assert_eq!(
            *changes.borrow(),
            [PreferenceChange::SetCamera(Some("usb.camera".into()))]
        );
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        window.close();
    }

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
