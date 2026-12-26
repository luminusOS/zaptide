use crate::model::MediaDevice;
use gstreamer::{self as gst, prelude::*};

#[derive(Default)]
pub(crate) struct AudioDevices {
    pub microphones: Vec<MediaDevice>,
    pub speakers: Vec<MediaDevice>,
}

impl AudioDevices {
    pub fn discover() -> Self {
        let mut audio = Self::default();
        if gst::init().is_err() {
            return audio;
        }
        let Some(provider) = gst::DeviceProviderFactory::by_name("pulsedeviceprovider") else {
            return audio;
        };
        for device in provider.devices() {
            let Ok(element) = device.create_element(None) else {
                continue;
            };
            let Some(name) = element.property::<Option<String>>("device") else {
                continue;
            };
            let devices = match device.device_class().as_str() {
                "Audio/Source" if !name.ends_with(".monitor") => &mut audio.microphones,
                "Audio/Sink" => &mut audio.speakers,
                _ => continue,
            };
            devices.push(MediaDevice {
                name,
                label: device.display_name().to_string(),
            });
        }
        audio
    }

    pub fn for_selection(microphone: Option<&str>, speaker: Option<&str>) -> Self {
        if microphone.is_some() || speaker.is_some() {
            Self::discover()
        } else {
            Self::default()
        }
    }

    pub fn microphone(&self, selected: Option<&str>) -> String {
        match connected(&self.microphones, selected) {
            Some(name) => format!("pulsesrc device=\"{name}\""),
            None => "autoaudiosrc".into(),
        }
    }

    pub fn speaker(&self, selected: Option<&str>) -> String {
        match connected(&self.speakers, selected) {
            Some(name) => format!("pulsesink device=\"{name}\""),
            None => "autoaudiosink".into(),
        }
    }
}

fn connected<'a>(devices: &'a [MediaDevice], selected: Option<&str>) -> Option<&'a str> {
    let selected = selected?;
    // Only PulseAudio name characters can enter a GStreamer description.
    if selected.is_empty()
        || !selected
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    {
        return None;
    }
    devices
        .iter()
        .find(|device| device.name == selected)
        .map(|device| device.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_invalid_devices_fall_back_independently() {
        let mut devices = AudioDevices::default();
        for name in ["usb.mic-1", "a\" ! fakesink", ""] {
            devices.microphones.push(MediaDevice {
                name: name.into(),
                label: "Mic".into(),
            });
        }
        for name in [None, Some("missing"), Some("a\" ! fakesink"), Some("")] {
            assert_eq!(devices.microphone(name), "autoaudiosrc");
        }
        assert_eq!(devices.speaker(Some("usb.mic-1")), "autoaudiosink");
        assert_eq!(
            devices.microphone(Some("usb.mic-1")),
            "pulsesrc device=\"usb.mic-1\""
        );
    }

    #[test]
    #[ignore = "requires an isolated PulseAudio server with synthetic.mic and synthetic.speaker"]
    fn private_audio_devices_route_calls_and_voice_notes() {
        use crate::calls::{CallMedia, VideoSlots};
        use std::sync::Arc;

        let available = AudioDevices::discover();
        assert!(
            available
                .microphones
                .iter()
                .all(|mic| !mic.name.ends_with(".monitor"))
        );
        let choices = crate::settings::CallDevices {
            microphone: Some("synthetic.mic".into()),
            speaker: Some("synthetic.speaker".into()),
            ..Default::default()
        };
        assert_eq!(
            available.microphone(choices.microphone.as_deref()),
            "pulsesrc device=\"synthetic.mic\""
        );
        assert_eq!(
            available.speaker(choices.speaker.as_deref()),
            "pulsesink device=\"synthetic.speaker\""
        );
        let (faults, received) = std::sync::mpsc::channel();
        let call = CallMedia::start_with_devices(
            Arc::new(VideoSlots::new(|| {})),
            Arc::new(move |fault| {
                let _ = faults.send(fault);
            }),
            &choices,
        )
        .unwrap();
        let frame =
            crate::calls::recv_within(&call.microphone(), std::time::Duration::from_secs(4))
                .unwrap();
        call.speaker().try_send(frame).unwrap();
        drop(call);
        assert!(received.try_recv().is_err());
        let recorder = crate::audio::Recorder::with_microphone(choices.microphone);
        let start = std::time::Instant::now();
        while recorder.levels().len() < 6 && start.elapsed().as_secs() < 4 {
            assert!(recorder.failure().is_none());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!recorder.finish().unwrap().is_empty());
    }
}
