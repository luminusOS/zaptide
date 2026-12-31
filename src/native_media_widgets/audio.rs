use super::{flexible_width::FlexibleWidth, *};
use crate::i18n::gettext;

/// The loudest of each run of bars, for areas with `room` for fewer of them.
fn bars_that_fit(bars: &[u8], room: usize) -> Vec<u8> {
    let shown = bars.len().min(room);
    (0..shown)
        .map(|index| {
            let run = index * bars.len() / shown..(index + 1) * bars.len() / shown;
            bars[run].iter().copied().max().unwrap_or_default()
        })
        .collect()
}

/// Draws voice-message bars (0-100) across the area; with `progress`, the played
/// part is brighter and a dot marks the position. Shared by playback and recording.
fn draw_waveform(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    width: i32,
    height: i32,
    bars: &[u8],
    progress: Option<f32>,
) {
    // Leave room for the progress dot at both ends.
    let dot = 5.0;
    let room = width as f64 - 2.0 * dot;
    // A bar needs a pixel, and another to stand apart from the next.
    let bars = bars_that_fit(bars, (room / 2.0) as usize);
    let n = bars.len();
    if n == 0 {
        return;
    }
    let color = area.color();
    let bar_width = room / n as f64;
    let played = progress.map_or(1.0, |p| p.clamp(0.0, 1.0));
    for (index, value) in bars.iter().enumerate() {
        let h = (f64::from(*value.min(&100)) / 100.0 * (height - 4) as f64).max(3.0);
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            if (index as f32) < played * n as f32 {
                0.9
            } else {
                0.35
            },
        );
        cr.rectangle(
            dot + index as f64 * bar_width,
            (height as f64 - h) / 2.0,
            (bar_width - 2.0).max(1.0),
            h,
        );
        let _ = cr.fill();
    }
    if progress.is_some() {
        cr.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            1.0,
        );
        cr.arc(
            dot + f64::from(played) * room,
            height as f64 / 2.0,
            dot,
            0.0,
            std::f64::consts::TAU,
        );
        let _ = cr.fill();
    }
}

/// Live microphone meter: the most recent loudness readings, drawn like a
/// voice-message waveform so both look the same.
#[derive(Clone)]
pub struct RecordingMeter {
    pub area: gtk::DrawingArea,
    bars: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
}

impl RecordingMeter {
    pub fn new() -> Self {
        let bars = std::rc::Rc::new(std::cell::RefCell::new(vec![0; crate::voice::BARS]));
        let area = gtk::DrawingArea::builder()
            .layout_manager(&FlexibleWidth::new(160, 32))
            .hexpand(true)
            .build();
        area.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Microphone level",
        ))]);
        let paint = bars.clone();
        area.set_draw_func(move |area, cr, width, height| {
            draw_waveform(area, cr, width, height, &paint.borrow(), None);
        });
        Self { area, bars }
    }

    /// Shows the latest readings, entering from the right of the message-sized row.
    pub fn set_levels(&self, levels: &[f32]) {
        let recent = &levels[levels.len().saturating_sub(crate::voice::BARS)..];
        let peak = recent
            .iter()
            .copied()
            .filter(|level| level.is_finite())
            .fold(0.02_f32, f32::max);
        let mut bars = vec![0; crate::voice::BARS - recent.len()];
        bars.extend(recent.iter().map(|level| {
            if level.is_finite() {
                ((level / peak).clamp(0.0, 1.0) * 100.0).round() as u8
            } else {
                0
            }
        }));
        *self.bars.borrow_mut() = bars;
        self.area.queue_draw();
    }
}

impl Default for RecordingMeter {
    fn default() -> Self {
        Self::new()
    }
}

/// Turns off the scroll handling built into GTK sliders. Otherwise scrolling a
/// conversation stops at a voice message under the pointer, seeks and plays it.
fn leave_wheel_to_the_conversation(seek: &gtk::Scale) {
    let controllers = seek.observe_controllers();
    for controller in controllers.iter::<gtk::glib::Object>().flatten() {
        if let Ok(scroll) = controller.downcast::<gtk::EventControllerScroll>() {
            scroll.set_propagation_phase(gtk::PropagationPhase::None);
        }
    }
}

/// Row-local GTK controls. Updating these avoids stealing focus during playback.
#[derive(Clone)]
pub struct AudioControls {
    pub widget: gtk::Box,
    button: gtk::Button,
    seek: gtk::Scale,
    time: gtk::Label,
    speed: gtk::Button,
    error: gtk::Label,
    waveform: gtk::DrawingArea,
    bars: std::rc::Rc<std::cell::RefCell<(Vec<u8>, f32)>>,
}

impl AudioControls {
    pub fn new(
        voice: &crate::native_voice::VoiceMessage,
        voice_note: bool,
        on_action: impl Fn(crate::native_voice::VoiceIntent) + Clone + 'static,
    ) -> Self {
        let playback = gtk::Box::builder().spacing(8).hexpand(true).build();
        let button = gtk::Button::builder()
            .css_classes(["circular", "flat"])
            .build();
        let action = on_action.clone();
        button.connect_clicked(move |_| action(crate::native_voice::VoiceIntent::Activate));
        playback.append(&button);

        let overlay = gtk::Overlay::new();
        overlay.set_hexpand(true);
        let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
        seek.set_draw_value(false);
        // The waveform shows progress; the scale only takes clicks and drags.
        seek.add_css_class("zaptide-audio-seek");
        seek.update_property(&[gtk::accessible::Property::Label(&gettext("Seek audio"))]);
        leave_wheel_to_the_conversation(&seek);
        let action = on_action.clone();
        seek.connect_change_value(move |_, _, value| {
            action(crate::native_voice::VoiceIntent::Seek(
                value.clamp(0.0, 1.0) as f32,
            ));
            gtk::glib::Propagation::Stop
        });

        let bars = std::rc::Rc::new(std::cell::RefCell::new((Vec::<u8>::new(), 0.0_f32)));
        let waveform = gtk::DrawingArea::builder()
            .layout_manager(&FlexibleWidth::new(160, 32))
            .build();
        waveform.set_hexpand(true);
        let paint = bars.clone();
        waveform.set_draw_func(move |area, cr, width, height| {
            let values = paint.borrow();
            draw_waveform(area, cr, width, height, &values.0, Some(values.1));
        });
        overlay.set_child(Some(&waveform));
        overlay.add_overlay(&seek);
        playback.append(&overlay);
        let details = gtk::Box::builder().spacing(8).build();
        let time = gtk::Label::builder()
            .css_classes(["numeric", "dim-label"])
            .build();
        details.append(&time);
        let speed = gtk::Button::builder()
            .css_classes(["flat", "zaptide-audio-speed"])
            .width_request(58)
            .build();
        speed.set_visible(voice_note);
        let action = on_action;
        speed.connect_clicked(move |_| action(crate::native_voice::VoiceIntent::CycleSpeed));
        details.append(&speed);
        // The time and speed take a second line where the waveform has no room.
        let widget = adw::WrapBox::builder()
            .css_classes(["zaptide-audio-controls"])
            .child_spacing(8)
            .wrap_policy(adw::WrapPolicy::Minimum)
            .align(1.0)
            .build();
        widget.append(&playback);
        widget.append(&details);
        let error = gtk::Label::builder()
            .css_classes(["error", "caption"])
            .wrap(true)
            .visible(false)
            .build();
        // Keep error alongside the controls instead of relegating it to a toast.
        let container = gtk::Box::new(gtk::Orientation::Vertical, 2);
        container.append(&widget);
        container.append(&error);
        let controls = Self {
            widget: container,
            button,
            seek,
            time,
            speed,
            error,
            waveform,
            bars,
        };
        controls.update(voice);
        controls
    }

    pub fn update(&self, voice: &crate::native_voice::VoiceMessage) {
        use crate::native_voice::VoiceControl;
        let (icon, label) = match voice.control {
            VoiceControl::Download => ("folder-download-symbolic", "Download audio"),
            VoiceControl::Loading => ("content-loading-symbolic", "Loading audio"),
            VoiceControl::Play => ("media-playback-start-symbolic", "Play audio"),
            VoiceControl::Pause => ("media-playback-pause-symbolic", "Pause audio"),
        };
        self.button.set_icon_name(icon);
        self.button.set_tooltip_text(Some(label));
        self.button
            .update_property(&[gtk::accessible::Property::Label(label)]);
        // The button stays sensitive while loading: disabling it would drop
        // the keyboard focus. `VoiceMessage::action` ignores presses then.
        // Pressing the slider starts loading. GTK cancels the drag of an
        // insensitive widget, so it stays sensitive once the file is here.
        self.seek.set_sensitive(voice.speed.is_some());
        self.seek.set_value(f64::from(voice.progress));
        self.time.set_label(&voice.time);
        let speed_label = voice.speed.as_deref().unwrap_or("1x");
        self.speed.set_label(speed_label);
        if speed_label == "1.5x" {
            self.speed.add_css_class("compact");
        } else {
            self.speed.remove_css_class("compact");
        }
        *self.bars.borrow_mut() = (voice.waveform.clone(), voice.progress);
        self.waveform.queue_draw();
        if let Some(error) = &voice.error {
            self.button.set_tooltip_text(Some(error));
        }
        self.error
            .set_label(voice.error.as_deref().unwrap_or_default());
        self.error.set_visible(voice.error.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_voice::VoiceIntent;

    #[test]
    fn a_narrow_waveform_keeps_the_loudest_bars() {
        let bars = [10, 80, 30, 20, 60, 50, 90];
        assert_eq!(bars_that_fit(&bars, 100), bars);
        assert_eq!(bars_that_fit(&bars, 7), bars);
        assert_eq!(bars_that_fit(&bars, 3), [80, 30, 90]);
        assert_eq!(bars_that_fit(&bars, 1), [90]);
        assert!(bars_that_fit(&bars, 0).is_empty());
        assert!(bars_that_fit(&[], 5).is_empty());
    }

    fn downloaded_voice(state: crate::audio::State) -> crate::native_voice::VoiceMessage {
        crate::native_voice::project(crate::native_voice::VoiceMessageInput {
            chat: "chat",
            message: "message",
            media: &crate::model::Media {
                mime: "audio/ogg".into(),
                size: 1_024,
                width: None,
                height: None,
                path: Some("voice.ogg".into()),
                state: crate::model::MediaState::Idle,
                view_once: false,
            },
            seconds: Some(30),
            waveform: &[40; 64],
            generated_waveform: None,
            playback: crate::audio::Status {
                state,
                position: std::time::Duration::ZERO,
                total: std::time::Duration::from_secs(30),
                pending_seek: None,
            },
            speed: 1.0,
        })
    }

    fn settle() {
        let context = gtk::glib::MainContext::default();
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < until {
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out: {what}");
            settle();
        }
        // The rest of a scroll animation or a second intent.
        settle();
    }

    /// Shows `child` in a window titled `title` and waits for the slider in it.
    fn present(title: &str, child: &impl IsA<gtk::Widget>, seek: &gtk::Scale) -> gtk::Window {
        let window = gtk::Window::builder()
            .title(title)
            .default_width(400)
            .default_height(300)
            .child(child)
            .build();
        window.present();
        wait_until("the slider is shown", || {
            seek.is_mapped() && seek.width() > 0
        });
        window
    }

    /// Sends pointer input at `fraction` of the slider's width.
    fn input_on_slider(action: &str, window: &gtk::Window, seek: &gtk::Scale, fraction: f32) {
        let bounds = seek.compute_bounds(window).unwrap();
        crate::wayland_input(&[
            action,
            window.title().as_deref().unwrap(),
            &(bounds.x() + bounds.width() * fraction).to_string(),
            &(bounds.y() + bounds.height() / 2.0).to_string(),
        ]);
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_play_button_keeps_focus_while_audio_loads() {
        adw::init().unwrap();
        let voice = downloaded_voice(crate::audio::State::Idle);
        let controls = AudioControls::new(&voice, true, |_| {});
        let window = gtk::Window::builder().child(&controls.widget).build();
        window.present();
        assert!(controls.button.grab_focus());
        for state in [crate::audio::State::Loading, crate::audio::State::Playing] {
            let voice = downloaded_voice(state);
            controls.update(&voice);
            assert_eq!(
                gtk::prelude::GtkWindowExt::focus(&window).as_ref(),
                Some(controls.button.upcast_ref()),
                "focus was lost in {state:?}"
            );
            if state == crate::audio::State::Loading {
                assert_eq!(voice.action(VoiceIntent::Activate), None);
            }
        }
        window.destroy();
    }

    #[test]
    #[ignore = "requires a private Wayland test session"]
    fn the_wheel_scrolls_past_a_voice_message_without_seeking() {
        adw::init().unwrap();
        let intents = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sent = intents.clone();
        let voice = downloaded_voice(crate::audio::State::Idle);
        let controls = AudioControls::new(&voice, true, move |intent| {
            sent.borrow_mut().push(intent);
        });
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&gtk::Box::builder().height_request(150).build());
        content.append(&controls.widget);
        content.append(&gtk::Box::builder().height_request(1000).build());
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build();
        let window = present("ZapTide Voice Scroll Fixture", &scroller, &controls.seek);

        input_on_slider("wheel-down", &window, &controls.seek, 0.5);
        wait_until("the wheel has an effect", || {
            scroller.vadjustment().value() > 0.0 || !intents.borrow().is_empty()
        });
        assert_eq!(*intents.borrow(), [], "the wheel must not seek");
        assert!(
            scroller.vadjustment().value() > 0.0,
            "the wheel must scroll the conversation"
        );

        input_on_slider("click", &window, &controls.seek, 0.5);
        wait_until("the click arrives", || !intents.borrow().is_empty());
        assert!(
            matches!(intents.borrow().last(), Some(VoiceIntent::Seek(at)) if (at - 0.5).abs() < 0.1),
            "a click must still seek: {:?}",
            intents.borrow()
        );

        intents.borrow_mut().clear();
        assert!(controls.seek.grab_focus());
        crate::wayland_input(&["Right"]);
        wait_until("the arrow key arrives", || !intents.borrow().is_empty());
        assert!(
            matches!(intents.borrow().last(), Some(VoiceIntent::Seek(_))),
            "the arrow keys must still seek: {:?}",
            intents.borrow()
        );
        window.destroy();
    }

    #[test]
    #[ignore = "requires a private Wayland test session"]
    fn a_drag_goes_on_while_the_voice_message_it_started_is_loading() {
        adw::init().unwrap();
        let intents = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sent = intents.clone();
        let voice = downloaded_voice(crate::audio::State::Idle);
        let controls = AudioControls::new(&voice, true, move |intent| {
            sent.borrow_mut().push(intent);
        });
        let window = present(
            "ZapTide Voice Drag Fixture",
            &controls.widget,
            &controls.seek,
        );

        input_on_slider("press", &window, &controls.seek, 0.2);
        wait_until("the press arrives", || !intents.borrow().is_empty());
        controls.update(&downloaded_voice(crate::audio::State::Loading));
        settle();
        for fraction in [0.4, 0.6, 0.8] {
            input_on_slider("move", &window, &controls.seek, fraction);
            settle();
        }
        input_on_slider("release", &window, &controls.seek, 0.8);
        let ends_at_release = || matches!(intents.borrow().last(), Some(VoiceIntent::Seek(at)) if (at - 0.8).abs() < 0.1);
        wait_until("the drag arrives", ends_at_release);
        assert!(
            ends_at_release(),
            "the release must not move it again: {:?}",
            intents.borrow()
        );
        window.destroy();
    }
}
