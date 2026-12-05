use super::*;
use crate::i18n::gettext;
use crate::native_media::NativeMediaAction;

/// Floating sound control for a sticker with audio.
///
/// The sticker itself always renders silently; this button starts in the muted
/// state and only leaves it while the sound plays. It uses only Adwaita
/// symbolic icons, no custom artwork.
#[derive(Clone)]
pub struct StickerSoundButton {
    button: gtk::Button,
    control: std::rc::Rc<std::cell::Cell<crate::native_sticker_sound::StickerSoundControl>>,
    seconds: std::rc::Rc<std::cell::Cell<Option<u32>>>,
}

impl StickerSoundButton {
    fn new(
        sound: &crate::native_sticker_sound::StickerSoundState,
        on_sound: std::rc::Rc<dyn Fn(NativeMediaAction)>,
        animation: std::rc::Rc<std::cell::RefCell<Option<StickerAnimation>>>,
    ) -> Self {
        let button = gtk::Button::builder()
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .css_classes(["osd", "circular", "zaptide-sticker-sound"])
            .build();
        // Keep the overlay small and out of the sticker's way, top-right.
        button.set_margin_top(4);
        button.set_margin_end(4);
        button.set_can_target(true);
        button.set_focusable(true);
        let control = std::rc::Rc::new(std::cell::Cell::new(sound.control));
        let seconds = std::rc::Rc::new(std::cell::Cell::new(sound.seconds));
        let action = on_sound.clone();
        let chat = sound.chat.clone();
        let message = sound.message.clone();
        // Restarting the picture on the same click keeps it in sync with the
        // sound. The control read here is the state before the toggle, which
        // runs right after: Play means sound is about to start, Pause means it
        // is about to stop.
        let replay_control = control.clone();
        let replay_seconds = seconds.clone();
        button.connect_clicked(move |_| {
            action(NativeMediaAction::ToggleStickerSound { chat: chat.clone(), message: message.clone() });
            match replay_control.get() {
                crate::native_sticker_sound::StickerSoundControl::Play => {
                    if let Some(animation) = animation.borrow().as_ref().filter(|a| a.is_animated()) {
                        let limit = replay_seconds
                            .get()
                            .map(|secs| std::time::Duration::from_secs(secs as u64))
                            .unwrap_or(STICKER_PLAY_LIMIT);
                        // `play` no-ops while already playing, so stop first to
                        // force a restart from frame 0 in sync with the audio.
                        animation.stop();
                        animation.play(Some(limit));
                    }
                }
                crate::native_sticker_sound::StickerSoundControl::Pause => {
                    if let Some(animation) = animation.borrow().as_ref() {
                        animation.stop();
                    }
                }
                _ => {}
            }
        });
        let control_button = Self {
            button,
            control,
            seconds,
        };
        control_button.update(sound);
        control_button
    }

    /// Reflects playback and download state without moving focus.
    pub fn update(&self, sound: &crate::native_sticker_sound::StickerSoundState) {
        use crate::native_sticker_sound::StickerSoundControl;
        self.control.set(sound.control);
        self.seconds.set(sound.seconds);
        let (icon, label) = match sound.control {
            StickerSoundControl::Download => (
                "folder-download-symbolic",
                gettext("Download sticker sound"),
            ),
            StickerSoundControl::Loading => (
                "content-loading-symbolic",
                gettext("Loading sticker sound"),
            ),
            StickerSoundControl::Play => (
                "audio-volume-muted-symbolic",
                gettext("Play sticker sound"),
            ),
            StickerSoundControl::Pause => (
                "audio-volume-high-symbolic",
                gettext("Pause sticker sound"),
            ),
        };
        let sensitive = !matches!(sound.control, StickerSoundControl::Loading);
        // Keep the muted icon for Play so the row stays silent until the
        // person asks for sound.
        self.button.set_icon_name(icon);
        self.button.set_tooltip_text(Some(&label));
        self.button
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        self.button.set_sensitive(sensitive);
        // Announce the state change for screen readers without moving focus.
        let description = match sound.control {
            StickerSoundControl::Pause => gettext("Playing sticker sound"),
            _ => gettext("Muted sticker sound"),
        };
        self.button
            .update_property(&[gtk::accessible::Property::Description(&description)]);
    }

    fn widget(&self) -> &gtk::Button {
        &self.button
    }
}

/// Stickers draw without a card, as on the phone. Until the file downloads,
/// a dim label keeps the row from collapsing.
///
/// When the sticker carries sound, the picture is wrapped in an overlay with
/// a small floating mute button at the top-right. The picture still animates
/// silently; only the button starts audio.
pub(super) fn append_sticker(
    parent: &gtk::Box,
    message: &Message,
    token: &DecodeToken,
    on_action: std::rc::Rc<dyn Fn(NativeMediaAction)>,
) -> Option<StickerSoundButton> {
    let Content::Sticker { media, .. } = &message.content else {
        return None;
    };
    let Some(path) = media.path.clone() else {
        let label = gtk::Label::new(Some(&gettext("Sticker")));
        label.set_xalign(0.0);
        label.add_css_class("dim-label");
        parent.append(&label);
        return None;
    };
    let sticker = gtk::Image::new();
    sticker.set_pixel_size(160);
    sticker.set_halign(gtk::Align::Start);
    let has_sound = message.content.sticker_audio().is_some();
    if has_sound {
        sticker.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Sticker with sound",
        ))]);
        sticker.set_tooltip_text(Some(&gettext("Sticker with sound")));
    } else {
        sticker.update_property(&[gtk::accessible::Property::Label(&gettext("Sticker"))]);
        // Keep the space reserved while decoding so the transcript does not jump.
        sticker.set_tooltip_text(Some(&gettext("Sticker")));
    }
    // Main-thread animation handle. The decode runs off the UI thread, but
    // the animation itself is created and replayed only here, so no Send
    // wrapper is needed.
    let animation: std::rc::Rc<std::cell::RefCell<Option<StickerAnimation>>> =
        std::rc::Rc::default();
    // Shared animation handle so the sound button can replay the picture
    // together with its audio.
    let sound_button = if has_sound {
        // Project the initial control from the message itself; live playback
        // updates arrive through the registry without rebuilding the row.
        let initial = crate::native_sticker_sound::project(
            message,
            crate::audio::Status::IDLE,
        );
        initial.map(|state| {
            let button =
                StickerSoundButton::new(&state, on_action.clone(), animation.clone());
            (button, state)
        })
    } else {
        None
    };
    if let Some((button, _)) = &sound_button {
        let overlay = gtk::Overlay::new();
        overlay.set_halign(gtk::Align::Start);
        overlay.set_child(Some(&sticker));
        overlay.add_overlay(button.widget());
        parent.append(&overlay);
    } else {
        parent.append(&sticker);
    }
    start_sticker_decode(sticker.downgrade(), path, token.issue(), animation);
    sound_button.map(|(button, _)| button)
}

/// One decoded sticker frame, scaled for the transcript.
pub(crate) struct StickerFrame {
    pub(super) texture_rgba: Vec<u8>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) delay_ms: u32,
}

pub(super) const STICKER_SIZE: u32 = 160;
/// Caps retained frames per visible sticker.
pub(super) const MAX_STICKER_FRAMES: usize = 64;

/// Frames read from one sticker, merged or not; later frames are dropped.
const MAX_STICKER_DECODED_FRAMES: usize = 1_024;

/// Decodes every frame of an animated WebP or GIF sticker, or its single
/// frame, keeping at most `MAX_STICKER_FRAMES` by merging neighbours. Stops
/// early when `current` turns false, as the row was recycled.
pub(super) fn decode_sticker(
    bytes: &[u8],
    current: impl Fn() -> bool,
) -> Option<Vec<StickerFrame>> {
    if bytes.starts_with(b"PK\x03\x04") {
        return decode_lottie_sticker(bytes, current, false);
    }
    use crate::native_media::{MAX_THUMBNAIL_DIMENSION, MAX_THUMBNAIL_PIXELS, image_limits};
    use image::{AnimationDecoder, ImageDecoder};
    let fits = |(width, height): (u32, u32)| {
        width > 0
            && height > 0
            && width <= MAX_THUMBNAIL_DIMENSION
            && height <= MAX_THUMBNAIL_DIMENSION
            && u64::from(width) * u64::from(height) <= MAX_THUMBNAIL_PIXELS
    };
    let cursor = std::io::Cursor::new(bytes);
    let frames: Box<dyn Iterator<Item = image::ImageResult<image::Frame>>> =
        match image::codecs::webp::WebPDecoder::new(cursor.clone()) {
            Ok(mut decoder) if decoder.has_animation() => {
                decoder.set_limits(image_limits()).ok()?;
                fits(decoder.dimensions()).then_some(())?;
                Box::new(decoder.into_frames())
            }
            _ if bytes.starts_with(b"GIF8") => {
                let mut decoder = image::codecs::gif::GifDecoder::new(cursor).ok()?;
                decoder.set_limits(image_limits()).ok()?;
                fits(decoder.dimensions()).then_some(())?;
                Box::new(decoder.into_frames())
            }
            _ => {
                let mut reader = image::ImageReader::new(cursor).with_guessed_format().ok()?;
                reader.limits(image_limits());
                let image = reader.decode().ok()?;
                Box::new(std::iter::once(Ok(image::Frame::new(image.to_rgba8()))))
            }
        };
    let mut kept: Vec<StickerFrame> = Vec::new();
    let mut step = 1;
    for (index, frame) in frames.take(MAX_STICKER_DECODED_FRAMES).enumerate() {
        if !current() {
            return None;
        }
        // A corrupt frame ends the animation; the frames before it still play.
        let Ok(frame) = frame else { break };
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        // Browsers treat delays under 20 ms as 100 ms; do the same before
        // merging, so merged frames keep the real duration.
        let delay_ms = match numerator / denominator.max(1) {
            delay if delay < 20 => 100,
            delay => delay,
        };
        if index % step != 0 {
            if let Some(last) = kept.last_mut() {
                last.delay_ms += delay_ms;
            }
            continue;
        }
        let image = image::DynamicImage::ImageRgba8(frame.into_buffer())
            .thumbnail(STICKER_SIZE, STICKER_SIZE)
            .to_rgba8();
        kept.push(StickerFrame {
            width: image.width(),
            height: image.height(),
            texture_rgba: image.into_raw(),
            delay_ms,
        });
        if kept.len() > MAX_STICKER_FRAMES {
            let mut pairs = std::mem::take(&mut kept).into_iter();
            while let Some(mut first) = pairs.next() {
                if let Some(second) = pairs.next() {
                    first.delay_ms += second.delay_ms;
                }
                kept.push(first);
            }
            step *= 2;
        }
    }
    (!kept.is_empty()).then_some(kept)
}

pub(crate) fn decode_lottie_preview(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() > crate::native_media::MAX_THUMBNAIL_INPUT_BYTES {
        return None;
    }
    let frame = decode_lottie_sticker(bytes, || true, true)?
        .into_iter()
        .next()?;
    Some((frame.width, frame.height, frame.texture_rgba))
}

fn decode_lottie_sticker(
    bytes: &[u8],
    current: impl Fn() -> bool,
    preview: bool,
) -> Option<Vec<StickerFrame>> {
    use std::io::Read;

    const MAX_JSON_BYTES: u64 = 1024 * 1024;
    const MAX_ARCHIVE_ENTRIES: usize = 32;
    const MAX_DURATION_SECONDS: f32 = 30.0;
    if !current() {
        return None;
    }
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return None;
    }
    let mut candidate = None;
    for index in 0..archive.len() {
        let file = archive.by_index(index).ok()?;
        let name = file.name().ok()?;
        if !file.is_dir() && name.ends_with(".json") {
            if name.ends_with("animation.json") {
                candidate = Some(index);
                break;
            }
            candidate.get_or_insert(index);
        }
    }
    let file = archive.by_index(candidate?).ok()?;
    if file.size() > MAX_JSON_BYTES {
        return None;
    }
    let mut json = Vec::new();
    file.take(MAX_JSON_BYTES + 1).read_to_end(&mut json).ok()?;
    if json.len() as u64 > MAX_JSON_BYTES || !current() {
        return None;
    }
    let mut value: serde_json::Value = serde_json::from_slice(&json).ok()?;
    if !prepare_lottie_json(&mut value) {
        return None;
    }
    let animation: rasterlottie::Animation = serde_json::from_value(value).ok()?;
    let frames = animation.out_point - animation.in_point;
    if animation.width == 0
        || animation.height == 0
        || animation.width > 1024
        || animation.height > 1024
        || !animation.frame_rate.is_finite()
        || !(1.0..=60.0).contains(&animation.frame_rate)
        || !animation.in_point.is_finite()
        || !frames.is_finite()
        || frames <= 0.0
        || frames / animation.frame_rate > MAX_DURATION_SECONDS
        || !safe_lottie_layers(&animation)
    {
        return None;
    }
    let count = if preview {
        1
    } else {
        (frames.ceil() as usize).min(MAX_STICKER_FRAMES)
    };
    let duration_ms = (frames * 1000.0 / animation.frame_rate).round() as u32;
    let mut config = rasterlottie::RenderConfig::default();
    config.scale = STICKER_SIZE as f32 / animation.width.max(animation.height) as f32;
    let prepared = rasterlottie::Renderer::default().prepare(&animation).ok()?;
    let mut output = Vec::with_capacity(count);
    for index in 0..count {
        if !current() {
            return None;
        }
        let frame = prepared
            .render_frame(
                animation.in_point + frames * index as f32 / count as f32,
                config,
            )
            .ok()?;
        let mut rgba = frame.pixels;
        for pixel in rgba.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = (u32::from(*channel) * 255)
                    .checked_div(alpha)
                    .unwrap_or(0)
                    .min(255) as u8;
            }
        }
        let start = duration_ms as u64 * index as u64 / count as u64;
        let end = duration_ms as u64 * (index + 1) as u64 / count as u64;
        output.push(StickerFrame {
            texture_rgba: rgba,
            width: frame.width,
            height: frame.height,
            delay_ms: (end - start) as u32,
        });
    }
    Some(output)
}

fn prepare_lottie_json(root: &mut serde_json::Value) -> bool {
    let mut pending = vec![root];
    let mut visited = 0;
    while let Some(value) = pending.pop() {
        visited += 1;
        if visited > 20_000 {
            return false;
        }
        match value {
            serde_json::Value::Object(object) => {
                if matches!(object.get("ty").and_then(|v| v.as_str()), Some("rp" | "sr")) {
                    return false;
                }
                // rasterlottie 0.3 expects a numeric split flag; WhatsApp also sends booleans.
                if object.get("s").and_then(|v| v.as_bool()) == Some(true)
                    && object.get("x").is_some_and(|v| v.is_object())
                    && object.get("y").is_some_and(|v| v.is_object())
                {
                    object.insert("s".into(), 1.into());
                }
                pending.extend(object.values_mut());
            }
            serde_json::Value::Array(array) => pending.extend(array),
            _ => {}
        }
    }
    true
}

fn safe_lottie_layers(animation: &rasterlottie::Animation) -> bool {
    fn visit(
        layers: &[rasterlottie::Layer],
        animation: &rasterlottie::Animation,
        depth: usize,
        budget: &mut usize,
    ) -> bool {
        if depth > 8 || layers.len() > *budget {
            return false;
        }
        *budget -= layers.len();
        layers.iter().all(|layer| {
            if layer.layer_type.0 != 0 {
                return true;
            }
            layer
                .ref_id
                .as_ref()
                .and_then(|id| animation.assets.iter().find(|asset| &asset.id == id))
                .is_none_or(|asset| visit(&asset.layers, animation, depth + 1, budget))
        })
    }
    visit(&animation.layers, animation, 0, &mut 512)
}

/// Concurrent sticker decodes. Thumbnails share a tighter budget; stickers get
/// their own so a transcript full of stickers still loads several at once
/// without starving photos. Four 160px WebP decodes stay smooth on modern
/// CPUs while keeping memory bounded by the per-file caps.
const MAX_STICKER_DECODES: usize = 4;
static ACTIVE_STICKER_DECODES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

struct StickerDecodePermit {
    _permit: crate::shared_resource::Permit<'static>,
}

impl StickerDecodePermit {
    fn acquire() -> Option<Self> {
        crate::shared_resource::Permit::acquire(&ACTIVE_STICKER_DECODES, MAX_STICKER_DECODES)
            .map(|permit| Self { _permit: permit })
    }
}

fn start_sticker_decode(
    image: glib::WeakRef<gtk::Image>,
    path: std::path::PathBuf,
    ticket: crate::native_media::DecodeTicket,
    shared: std::rc::Rc<std::cell::RefCell<Option<StickerAnimation>>>,
) {
    if !ticket.is_current() || image.upgrade().is_none() {
        return;
    }
    let Some(permit) = StickerDecodePermit::acquire() else {
        let shared = shared.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(50), move || {
            start_sticker_decode(image, path, ticket, shared);
        });
        return;
    };
    // Display stays on the GPU via `gdk::MemoryTexture`; only the WebP/GIF
    // decode runs on a worker thread. `gio::spawn_blocking` plus
    // `spawn_future_local` keeps the animation handle on the main thread, so
    // the sound button can replay it without any Send wrapper.
    let ticket_decode = ticket.clone();
    let decode = gtk::gio::spawn_blocking(move || {
        let _permit = permit;
        decode_sticker_file(&path, || ticket_decode.is_current())
    });
    glib::spawn_future_local(async move {
        let frames = match decode.await {
            Ok(frames) => frames,
            Err(_) => return,
        };
        let Some(image) = image.upgrade() else {
            return;
        };
        if !ticket.is_current() {
            return;
        }
        let Some(frames) = frames else {
            // Same fallback as a sticker without a file.
            image.set_visible(false);
            // With sound the image lives inside an overlay; without it
            // directly in the row's box.
            if let Some(overlay) = image.parent().and_downcast::<gtk::Overlay>() {
                overlay.set_visible(false);
                if let Some(parent) = overlay.parent().and_downcast::<gtk::Box>() {
                    let label = gtk::Label::new(Some(&gettext("Sticker")));
                    label.set_xalign(0.0);
                    label.add_css_class("dim-label");
                    parent.append(&label);
                }
            } else if let Some(parent) = image.parent().and_downcast::<gtk::Box>() {
                let label = gtk::Label::new(Some(&gettext("Sticker")));
                label.set_xalign(0.0);
                label.add_css_class("dim-label");
                parent.append(&label);
            }
            return;
        };
        let animation = StickerAnimation::new(&image, frames);
        *shared.borrow_mut() = Some(animation.clone());
        if animation.is_animated() {
            animation.play(Some(STICKER_PLAY_LIMIT));
            // Pointing at a sticker that has stopped plays it again.
            let hover = gtk::EventControllerMotion::new();
            hover.connect_enter(move |_, _, _| animation.play(Some(STICKER_PLAY_LIMIT)));
            image.add_controller(hover);
        }
    });
}

/// How long a sticker in the conversation animates before it rests on its
/// first frame; it finishes the loop it is in first.
const STICKER_PLAY_LIMIT: std::time::Duration = std::time::Duration::from_secs(8);

/// Decodes a sticker file for animation, or `None` when it is unreadable,
/// too large, or `current` turns false first.
pub(crate) fn decode_sticker_file(
    path: &std::path::Path,
    current: impl Fn() -> bool,
) -> Option<Vec<StickerFrame>> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > crate::native_media::MAX_THUMBNAIL_INPUT_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    decode_sticker(&bytes, current)
}

/// Decoded sticker frames shown on an image, played on demand.
#[derive(Clone)]
pub(crate) struct StickerAnimation {
    image: glib::WeakRef<gtk::Image>,
    frames: std::rc::Rc<Vec<(gdk::MemoryTexture, u32)>>,
    /// Bumped by every play and stop, so timers of an older run end.
    generation: std::rc::Rc<std::cell::Cell<u64>>,
    playing: std::rc::Rc<std::cell::Cell<bool>>,
}

impl StickerAnimation {
    /// Uploads the frames and shows the first one on `image`.
    pub(crate) fn new(image: &gtk::Image, frames: Vec<StickerFrame>) -> Self {
        let frames: Vec<(gdk::MemoryTexture, u32)> = frames
            .into_iter()
            .map(|frame| {
                let texture = gdk::MemoryTexture::new(
                    frame.width as i32,
                    frame.height as i32,
                    gdk::MemoryFormat::R8g8b8a8,
                    &glib::Bytes::from_owned(frame.texture_rgba),
                    frame.width as usize * 4,
                );
                (texture, frame.delay_ms)
            })
            .collect();
        if let Some((first, _)) = frames.first() {
            image.set_paintable(Some(first));
        }
        Self {
            image: image.downgrade(),
            frames: std::rc::Rc::new(frames),
            generation: Default::default(),
            playing: Default::default(),
        }
    }

    pub(crate) fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// Plays from the first frame, unless already playing. With a `limit`,
    /// stops on the first frame at the end of the loop that reaches it.
    pub(crate) fn play(&self, limit: Option<std::time::Duration>) {
        if !self.is_animated() || self.playing.replace(true) {
            return;
        }
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        let budget = limit.map(|limit| limit.as_millis() as u64);
        self.schedule(generation, 0, budget);
    }

    /// Stops and shows the first frame again.
    pub(crate) fn stop(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.playing.set(false);
        if let (Some(image), Some((first, _))) = (self.image.upgrade(), self.frames.first()) {
            image.set_paintable(Some(first));
        }
    }

    /// Shows the frame after `index` once its delay passes. Hidden stickers
    /// wait without advancing or spending their budget.
    fn schedule(&self, generation: u64, index: usize, budget: Option<u64>) {
        let delay = self.frames[index].1;
        let animation = self.clone();
        glib::timeout_add_local_once(
            std::time::Duration::from_millis(u64::from(delay)),
            move || {
                if animation.generation.get() != generation {
                    return;
                }
                let Some(image) = animation.image.upgrade() else {
                    return;
                };
                if !image.is_mapped() {
                    animation.schedule(generation, index, budget);
                    return;
                }
                let next = (index + 1) % animation.frames.len();
                let budget = budget.map(|budget| budget.saturating_sub(u64::from(delay)));
                if next == 0 && budget == Some(0) {
                    animation.stop();
                    return;
                }
                image.set_paintable(Some(&animation.frames[next].0));
                animation.schedule(generation, next, budget);
            },
        );
    }
}
