//! Composer for posting a status update: text on a coloured background, or a
//! photo (with a small editor) or a video, each with an optional caption.

use gtk::{gio, glib};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{cell::Cell, cell::RefCell, path::Path, path::PathBuf, rc::Rc};

use super::StatusPost;
use super::status_editor::PhotoEditor;
use super::status_privacy::{show_status_privacy, summary};
use crate::i18n::gettext;
use crate::model::status::{
    STATUS_PHOTO_MAX_BYTES, STATUS_TEXT_MAX_CHARS, STATUS_VIDEO_MAX_BYTES,
    STATUS_VIDEO_MAX_SECONDS, STATUS_VIDEO_SOURCE_MAX_BYTES, StatusPrivacy,
};
use crate::native_media::DecodeToken;

/// Background choices for text statuses, as 0xAARRGGBB.
const TEXT_BACKGROUNDS: [u32; 12] = [
    0xFF1E6E4F, // WhatsApp green
    0xFF00838F, // teal
    0xFF0277BD, // blue
    0xFF3949AB, // indigo
    0xFF6A1B9A, // purple
    0xFFAD1457, // pink
    0xFFC62828, // red
    0xFFE65100, // orange
    0xFFF9A825, // amber
    0xFF2E7D32, // green
    0xFF37474F, // slate
    0xFF4E342E, // brown
];

/// What each of `TEXT_BACKGROUNDS` is called, in the same order.
fn background_names() -> [String; TEXT_BACKGROUNDS.len()] {
    [
        gettext("Dark green"),
        gettext("Teal"),
        gettext("Blue"),
        gettext("Indigo"),
        gettext("Purple"),
        gettext("Pink"),
        gettext("Red"),
        gettext("Orange"),
        gettext("Amber"),
        gettext("Green"),
        gettext("Slate"),
        gettext("Brown"),
    ]
}

/// Videos that can be picked; what WhatsApp cannot play is converted first.
const VIDEO_TYPES: [&str; 6] = [
    "video/mp4",
    "video/quicktime",
    "video/3gpp",
    "video/webm",
    "video/x-matroska",
    "video/x-msvideo",
];
const PHOTO_TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];

/// Shortest clip the trimmer allows, in seconds.
const MIN_CLIP_SECONDS: f64 = 1.0;

/// How long a photo may take to decode before the file is called unreadable.
const PHOTO_DECODE_SECS: u32 = 12;

thread_local! {
    static SWATCH_STYLES: Cell<bool> = const { Cell::new(false) };
}

/// Styles every swatch colour once. A provider per dialog would pile up on
/// the display and restyle the whole application on each later load.
fn install_swatch_styles() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    if SWATCH_STYLES.replace(true) {
        return;
    }
    let css: String = TEXT_BACKGROUNDS
        .iter()
        .map(|color| {
            format!(
                ".zaptide-swatch-{color:08X} {{ background: #{:06X}; }}\n",
                color & 0xFFFFFF
            )
        })
        .collect();
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// What the media page holds.
enum Chosen {
    Nothing,
    Photo,
    Video(PathBuf),
}

/// `m:ss` for a length in seconds.
fn clock(seconds: f64) -> String {
    let whole = seconds.round() as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

fn megabytes(bytes: u64) -> String {
    (bytes / (1024 * 1024)).to_string()
}

fn mime_of(path: &Path) -> String {
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned()
}

/// What the composer needs from the application.
pub(super) struct ComposerContext {
    /// Contacts as canonical id and display name, for the privacy lists.
    pub(super) contacts: Vec<(String, String)>,
    /// The user's stickers, without the ones that carry a sound.
    pub(super) stickers: Vec<PathBuf>,
    /// The audience picked last, or the phone's.
    pub(super) privacy: StatusPrivacy,
    /// Runs when the user picks another audience.
    pub(super) on_privacy: Box<dyn Fn(StatusPrivacy)>,
    /// The account's folder for prepared photos and videos.
    pub(super) drafts_dir: PathBuf,
    /// Opens directly on the photo or video page when true.
    pub(super) start_with_media: bool,
    /// Runs when the dialog closes, however it was closed.
    pub(super) on_closed: Box<dyn Fn()>,
}

/// What the thread preparing a video reports.
enum VideoStep {
    /// Fraction converted so far.
    Converting(f64),
    /// The file to post, unless it could not be prepared.
    Done(Option<PathBuf>),
}

/// Where an edited photo or a converted video is kept so the sent update can
/// show it again.
fn draft_path(directory: &Path, extension: &str) -> Option<PathBuf> {
    std::fs::create_dir_all(directory).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some(directory.join(format!("status-{stamp}.{extension}")))
}

/// Opens the new-status dialog; `on_post` runs when the user shares.
pub(super) fn show_status_composer(
    parent: &adw::ApplicationWindow,
    context: ComposerContext,
    on_post: impl Fn(StatusPost) + 'static,
) {
    install_swatch_styles();

    let builder = super::runtime::ui_builder("status/composer");
    let dialog: adw::Dialog = super::runtime::ui_object(&builder, "dialog");
    let cancel: gtk::Button = super::runtime::ui_object(&builder, "cancel");
    let switcher: adw::ViewSwitcher = super::runtime::ui_object(&builder, "switcher");
    let share: gtk::Button = super::runtime::ui_object(&builder, "share");
    let toasts: adw::ToastOverlay = super::runtime::ui_object(&builder, "toasts");
    let stack: adw::ViewStack = super::runtime::ui_object(&builder, "stack");
    let text_stack_page: adw::ViewStackPage =
        super::runtime::ui_object(&builder, "text_stack_page");
    let media_stack_page: adw::ViewStackPage =
        super::runtime::ui_object(&builder, "media_stack_page");
    let canvas: gtk::Overlay = super::runtime::ui_object(&builder, "canvas");
    let text_view: gtk::TextView = super::runtime::ui_object(&builder, "text_view");
    let hint: gtk::Label = super::runtime::ui_object(&builder, "hint");
    let counter: gtk::Label = super::runtime::ui_object(&builder, "counter");
    let probe: gtk::DrawingArea = super::runtime::ui_object(&builder, "probe");
    let swatches: gtk::Box = super::runtime::ui_object(&builder, "swatches");
    let media_stack: gtk::Stack = super::runtime::ui_object(&builder, "media_stack");
    let empty: adw::StatusPage = super::runtime::ui_object(&builder, "empty");
    let pick: gtk::Button = super::runtime::ui_object(&builder, "pick");
    let photo_slot: adw::Bin = super::runtime::ui_object(&builder, "photo_slot");
    let video: gtk::Video = super::runtime::ui_object(&builder, "video");
    let video_info: gtk::Label = super::runtime::ui_object(&builder, "video_info");
    let mute_button: gtk::ToggleButton = super::runtime::ui_object(&builder, "mute_button");
    let trim_label: gtk::Label = super::runtime::ui_object(&builder, "trim_label");
    let timeline: gtk::DrawingArea = super::runtime::ui_object(&builder, "timeline");
    let start_label: gtk::Label = super::runtime::ui_object(&builder, "start_label");
    let start_scale: gtk::Scale = super::runtime::ui_object(&builder, "start_scale");
    let end_label: gtk::Label = super::runtime::ui_object(&builder, "end_label");
    let end_scale: gtk::Scale = super::runtime::ui_object(&builder, "end_scale");
    let media_controls: gtk::Box = super::runtime::ui_object(&builder, "media_controls");
    let caption: adw::EntryRow = super::runtime::ui_object(&builder, "caption");
    let another: gtk::Button = super::runtime::ui_object(&builder, "another");
    let progress_box: gtk::Box = super::runtime::ui_object(&builder, "progress_box");
    let progress_label: gtk::Label = super::runtime::ui_object(&builder, "progress_label");
    let progress_bar: gtk::ProgressBar = super::runtime::ui_object(&builder, "progress_bar");
    let privacy_button: gtk::Button = super::runtime::ui_object(&builder, "privacy_button");
    let privacy_content: adw::ButtonContent =
        super::runtime::ui_object(&builder, "privacy_content");

    dialog.set_title(&gettext("New status"));
    cancel.set_label(&gettext("Cancel"));
    share.set_label(&gettext("Share"));
    text_stack_page.set_title(Some(&gettext("Text")));
    media_stack_page.set_title(Some(&gettext("Photo or video")));
    if context.start_with_media {
        stack.set_visible_child_name("media");
    }
    let toast = {
        let toasts = toasts.downgrade();
        Rc::new(move |message: String| {
            if let Some(toasts) = toasts.upgrade() {
                toasts.add_toast(adw::Toast::new(&message));
            }
        })
    };

    // Text page: the message on a coloured background.
    let background = Rc::new(Cell::new(TEXT_BACKGROUNDS[0]));
    canvas.add_css_class(&format!("zaptide-swatch-{:08X}", TEXT_BACKGROUNDS[0]));
    let type_hint = gettext("Type a status");
    text_view.update_property(&[gtk::accessible::Property::Label(&type_hint)]);
    hint.set_label(&type_hint);

    // The text sits in the middle of the canvas, whatever its length, while
    // the whole canvas stays a place to click and type.
    let center: Rc<dyn Fn()> = {
        let (text_view, canvas) = (text_view.downgrade(), canvas.downgrade());
        Rc::new(move || {
            let (Some(text_view), Some(canvas)) = (text_view.upgrade(), canvas.upgrade()) else {
                return;
            };
            let buffer = text_view.buffer();
            let line = text_view
                .iter_location(&buffer.start_iter())
                .height()
                .max(1);
            let mut lines = 1;
            let mut at = buffer.start_iter();
            while text_view.forward_display_line(&mut at) && lines < 64 {
                lines += 1;
            }
            let margin = ((canvas.height() - lines * line) / 2).max(16);
            if text_view.top_margin() != margin {
                text_view.set_top_margin(margin);
            }
        })
    };
    {
        let center = Rc::clone(&center);
        probe.connect_resize(move |_, _, _| {
            let center = Rc::clone(&center);
            // After this layout pass, which the new margin must not disturb.
            glib::idle_add_local_once(move || center());
        });
    }
    {
        let center = Rc::clone(&center);
        text_view.buffer().connect_changed(move |_| center());
    }

    let mut group: Option<gtk::ToggleButton> = None;
    for (color, name) in TEXT_BACKGROUNDS.into_iter().zip(background_names()) {
        let swatch = gtk::ToggleButton::new();
        swatch.set_tooltip_text(Some(&name));
        swatch.update_property(&[gtk::accessible::Property::Label(&name)]);
        swatch.add_css_class("circular");
        swatch.add_css_class("zaptide-swatch");
        swatch.add_css_class(&format!("zaptide-swatch-{color:08X}"));
        match &group {
            Some(first) => swatch.set_group(Some(first)),
            None => {
                swatch.set_active(true);
                group = Some(swatch.clone());
            }
        }
        let (chosen, canvas) = (Rc::clone(&background), canvas.downgrade());
        swatch.connect_toggled(move |toggled| {
            if !toggled.is_active() {
                return;
            }
            let Some(canvas) = canvas.upgrade() else {
                return;
            };
            canvas.remove_css_class(&format!("zaptide-swatch-{:08X}", chosen.get()));
            chosen.set(color);
            canvas.add_css_class(&format!("zaptide-swatch-{color:08X}"));
        });
        swatches.append(&swatch);
    }

    // Media page: pick a file, then edit the photo or preview the video.
    let chosen: Rc<RefCell<Chosen>> = Rc::new(RefCell::new(Chosen::Nothing));
    let ticket = Rc::new(Cell::new(0u32));
    let decode = DecodeToken::default();
    let editor = PhotoEditor::new(context.stickers);
    photo_slot.set_child(Some(editor.widget()));

    empty.set_title(&gettext("Photo or video"));
    empty.set_description(Some(
        &gettext("Videos of up to {seconds} seconds fit in a status; longer ones can be trimmed")
            .replace("{seconds}", &STATUS_VIDEO_MAX_SECONDS.to_string()),
    ));
    pick.set_label(&gettext("Choose photo or video"));

    let duration = Rc::new(Cell::new(0.0f64));
    let range = Rc::new(Cell::new((0.0f64, 0.0f64)));
    let syncing = Rc::new(Cell::new(false));
    // The whole clip as a bar: the part that will be sent is highlighted and
    // a line follows the preview.
    let playhead = Rc::new(Cell::new(0.0f64));
    timeline.update_property(&[gtk::accessible::Property::Label(&gettext("Video timeline"))]);
    {
        let (duration, range, playhead) = (
            Rc::clone(&duration),
            Rc::clone(&range),
            Rc::clone(&playhead),
        );
        timeline.set_draw_func(move |area, cairo, width, height| {
            let total = duration.get();
            if total <= 0.0 {
                return;
            }
            let (w, h) = (f64::from(width), f64::from(height));
            let at = |seconds: f64| (seconds / total).clamp(0.0, 1.0) * w;
            let text = area.color();
            let accent = adw::StyleManager::default().accent_color_rgba();
            let (top, thickness) = (h / 2.0 - 5.0, 10.0);
            let (start, end) = range.get();
            cairo.set_source_rgba(
                f64::from(text.red()),
                f64::from(text.green()),
                f64::from(text.blue()),
                0.18,
            );
            cairo.rectangle(0.0, top, w, thickness);
            let _ = cairo.fill();
            cairo.set_source_rgba(
                f64::from(accent.red()),
                f64::from(accent.green()),
                f64::from(accent.blue()),
                1.0,
            );
            cairo.rectangle(
                at(start),
                top - 2.0,
                (at(end) - at(start)).max(2.0),
                thickness + 4.0,
            );
            let _ = cairo.fill();
            let line = at(playhead.get()).clamp(1.0, w - 1.0);
            cairo.set_source_rgba(
                f64::from(text.red()),
                f64::from(text.green()),
                f64::from(text.blue()),
                0.95,
            );
            cairo.rectangle(line - 1.0, 1.0, 2.0, h - 2.0);
            let _ = cairo.fill();
        });
    }
    // Sending the clip without its sound, as the official client allows.
    let muted = Rc::new(Cell::new(false));
    let mute_label = gettext("Send without sound");
    mute_button.set_tooltip_text(Some(&mute_label));
    mute_button.update_property(&[gtk::accessible::Property::Label(&mute_label)]);
    {
        let (muted, video) = (Rc::clone(&muted), video.downgrade());
        mute_button.connect_toggled(move |button| {
            muted.set(button.is_active());
            button.set_icon_name(if button.is_active() {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
            if let Some(stream) = video.upgrade().and_then(|video| video.media_stream()) {
                stream.set_muted(button.is_active());
            }
        });
    }
    let start_text = gettext("Start");
    let end_text = gettext("End");
    start_label.set_label(&start_text);
    end_label.set_label(&end_text);
    start_scale.update_property(&[gtk::accessible::Property::Label(&start_text)]);
    end_scale.update_property(&[gtk::accessible::Property::Label(&end_text)]);

    // Moves the clip's ends; the longest clip WhatsApp takes is the limit.
    let apply: Rc<dyn Fn(f64, f64)> = {
        let (start_scale, end_scale, trim_label, video, timeline) = (
            start_scale.downgrade(),
            end_scale.downgrade(),
            trim_label.downgrade(),
            video.downgrade(),
            timeline.downgrade(),
        );
        let (range, syncing) = (Rc::clone(&range), Rc::clone(&syncing));
        Rc::new(move |start, end| {
            let (old_start, old_end) = range.get();
            let moved = old_start != start;
            let end_moved = old_end != end;
            range.set((start, end));
            syncing.set(true);
            if let Some(scale) = start_scale.upgrade() {
                scale.set_value(start);
            }
            if let Some(scale) = end_scale.upgrade() {
                scale.set_value(end);
            }
            syncing.set(false);
            if let Some(timeline) = timeline.upgrade() {
                timeline.queue_draw();
            }
            if let Some(label) = trim_label.upgrade() {
                label.set_label(
                    &gettext("{start} to {end} ({length})")
                        .replace("{start}", &clock(start))
                        .replace("{end}", &clock(end))
                        .replace("{length}", &clock(end - start)),
                );
            }
            // Show where the cut lands: the new start, or the last second of
            // the clip when its end moved.
            if (moved || end_moved)
                && let Some(stream) = video.upgrade().and_then(|video| video.media_stream())
            {
                let at = if moved { start } else { (end - 1.0).max(start) };
                stream.seek((at * 1_000_000.0) as i64);
            }
        })
    };
    {
        let (apply, range, duration, syncing) = (
            Rc::clone(&apply),
            Rc::clone(&range),
            Rc::clone(&duration),
            Rc::clone(&syncing),
        );
        start_scale.connect_value_changed(move |scale| {
            if syncing.get() {
                return;
            }
            let (max, total) = (f64::from(STATUS_VIDEO_MAX_SECONDS), duration.get());
            let start = scale
                .value()
                .clamp(0.0, (total - MIN_CLIP_SECONDS).max(0.0));
            let mut end = range.get().1;
            if end - start > max {
                end = start + max;
            }
            if end < start + MIN_CLIP_SECONDS {
                end = (start + MIN_CLIP_SECONDS).min(total);
            }
            apply(start, end);
        });
    }
    {
        let (apply, range, duration, syncing) = (
            Rc::clone(&apply),
            Rc::clone(&range),
            Rc::clone(&duration),
            Rc::clone(&syncing),
        );
        end_scale.connect_value_changed(move |scale| {
            if syncing.get() {
                return;
            }
            let (max, total) = (f64::from(STATUS_VIDEO_MAX_SECONDS), duration.get());
            let end = scale.value().clamp(MIN_CLIP_SECONDS.min(total), total);
            let mut start = range.get().0;
            if end - start > max {
                start = end - max;
            }
            if end < start + MIN_CLIP_SECONDS {
                start = (end - MIN_CLIP_SECONDS).max(0.0);
            }
            apply(start, end);
        });
    }

    caption.set_title(&gettext("Status caption"));
    another.set_label(&gettext("Choose another file"));

    let privacy = Rc::new(RefCell::new(context.privacy));
    let contacts = Rc::new(context.contacts);

    privacy_content.set_label(&summary(&privacy.borrow()));
    privacy_button.set_tooltip_text(Some(&gettext("Status privacy")));
    let transcoding = gettext("Transcoding video…");
    progress_label.set_label(&transcoding);
    progress_bar.update_property(&[gtk::accessible::Property::Label(&transcoding)]);

    // Share stays disabled until the open page holds something to post.
    let refresh: Rc<dyn Fn()> = {
        let (buffer, chosen, share, stack, counter, hint, privacy) = (
            text_view.buffer(),
            Rc::clone(&chosen),
            share.downgrade(),
            stack.downgrade(),
            counter.downgrade(),
            hint.downgrade(),
            Rc::clone(&privacy),
        );
        Rc::new(move || {
            let (Some(share), Some(stack)) = (share.upgrade(), stack.upgrade()) else {
                return;
            };
            let length = buffer.char_count() as usize;
            if let Some(hint) = hint.upgrade() {
                hint.set_visible(length == 0);
            }
            if let Some(counter) = counter.upgrade() {
                counter.set_visible(length * 10 >= STATUS_TEXT_MAX_CHARS * 8);
                counter.set_label(&format!("{length}/{STATUS_TEXT_MAX_CHARS}"));
            }
            let ready = match stack.visible_child_name().as_deref() {
                Some("media") => !matches!(*chosen.borrow(), Chosen::Nothing),
                _ => {
                    let (start, end) = (buffer.start_iter(), buffer.end_iter());
                    let has_text = !buffer.text(&start, &end, true).trim().is_empty();
                    has_text && length <= STATUS_TEXT_MAX_CHARS
                }
            };
            share.set_sensitive(ready && privacy.borrow().is_usable());
        })
    };
    {
        let refresh = Rc::clone(&refresh);
        text_view.buffer().connect_changed(move |_| refresh());
    }
    {
        let (refresh, text_view) = (Rc::clone(&refresh), text_view.downgrade());
        stack.connect_visible_child_name_notify(move |stack| {
            refresh();
            if stack.visible_child_name().as_deref() == Some("text")
                && let Some(text_view) = text_view.upgrade()
            {
                text_view.grab_focus();
            }
        });
    }
    refresh();

    // Showing a validated file on the media page.
    let show_photo = {
        let (chosen, editor, media_stack, media_controls, refresh) = (
            Rc::clone(&chosen),
            Rc::clone(&editor),
            media_stack.downgrade(),
            media_controls.downgrade(),
            Rc::clone(&refresh),
        );
        Rc::new(move |texture: gtk::gdk::Texture| {
            editor.load(texture);
            *chosen.borrow_mut() = Chosen::Photo;
            if let (Some(stack), Some(controls)) = (media_stack.upgrade(), media_controls.upgrade())
            {
                stack.set_visible_child_name("photo");
                controls.set_visible(true);
            }
            refresh();
        })
    };
    let show_video = {
        let (chosen, video, video_info, media_stack, media_controls, refresh) = (
            Rc::clone(&chosen),
            video.downgrade(),
            video_info.downgrade(),
            media_stack.downgrade(),
            media_controls.downgrade(),
            Rc::clone(&refresh),
        );
        let (apply, range, duration, start_scale, end_scale, syncing) = (
            Rc::clone(&apply),
            Rc::clone(&range),
            Rc::clone(&duration),
            start_scale.downgrade(),
            end_scale.downgrade(),
            Rc::clone(&syncing),
        );
        let (playhead, timeline, mute_button) = (
            Rc::clone(&playhead),
            timeline.downgrade(),
            mute_button.downgrade(),
        );
        Rc::new(move |path: PathBuf, seconds: f64, bytes: u64| {
            if let Some(video) = video.upgrade() {
                video.set_file(Some(&gio::File::for_path(&path)));
                video.set_loop(true);
                // The preview plays only the chosen stretch, over and over.
                if let Some(stream) = video.media_stream() {
                    let (range, playhead, timeline) =
                        (Rc::clone(&range), Rc::clone(&playhead), timeline.clone());
                    stream.connect_timestamp_notify(move |stream| {
                        let (start, end) = range.get();
                        let now = stream.timestamp() as f64 / 1_000_000.0;
                        playhead.set(now);
                        if let Some(timeline) = timeline.upgrade() {
                            timeline.queue_draw();
                        }
                        if stream.is_playing() && end > start && (now >= end || now < start - 0.5) {
                            stream.seek((start * 1_000_000.0) as i64);
                        }
                    });
                }
            }
            // Each file starts with its sound on.
            if let Some(button) = mute_button.upgrade() {
                button.set_active(false);
            }
            if let Some(info) = video_info.upgrade() {
                let megabytes = (bytes / (1024 * 1024)).max(1);
                info.set_label(&format!("{} · {megabytes} MB", clock(seconds)));
            }
            duration.set(seconds);
            syncing.set(true);
            for scale in [start_scale.upgrade(), end_scale.upgrade()]
                .into_iter()
                .flatten()
            {
                scale.set_range(0.0, seconds);
            }
            syncing.set(false);
            // A long video starts as its first stretch that WhatsApp takes.
            apply(0.0, seconds.min(f64::from(STATUS_VIDEO_MAX_SECONDS)));
            *chosen.borrow_mut() = Chosen::Video(path);
            if let (Some(stack), Some(controls)) = (media_stack.upgrade(), media_controls.upgrade())
            {
                stack.set_visible_child_name("video");
                controls.set_visible(true);
            }
            refresh();
        })
    };

    // Checks a picked file against WhatsApp's limits before showing it.
    let accept = {
        let (toast, ticket, decode, show_photo, show_video) = (
            Rc::clone(&toast),
            Rc::clone(&ticket),
            decode.clone(),
            Rc::clone(&show_photo),
            Rc::clone(&show_video),
        );
        Rc::new(move |path: PathBuf| {
            let generation = ticket.get().wrapping_add(1);
            ticket.set(generation);
            let mime = mime_of(&path);
            let Ok(size) = std::fs::metadata(&path).map(|meta| meta.len()) else {
                toast(gettext("The file could not be read"));
                return;
            };
            if VIDEO_TYPES.contains(&mime.as_str()) {
                if size > STATUS_VIDEO_SOURCE_MAX_BYTES {
                    toast(
                        gettext("The video is larger than {size} MB")
                            .replace("{size}", &megabytes(STATUS_VIDEO_SOURCE_MAX_BYTES)),
                    );
                    return;
                }
                let (sender, receiver) = async_channel::bounded::<Option<f64>>(1);
                let probe_path = path.clone();
                let spawned = std::thread::Builder::new()
                    .name("zaptide-video-probe".into())
                    .spawn(move || {
                        let _ =
                            sender.send_blocking(crate::video_probe::duration_seconds(&probe_path));
                    });
                if spawned.is_err() {
                    toast(gettext("The video could not be read"));
                    return;
                }
                let (toast, ticket, show_video) = (
                    Rc::clone(&toast),
                    Rc::clone(&ticket),
                    Rc::clone(&show_video),
                );
                glib::spawn_future_local(async move {
                    let seconds = receiver.recv().await.ok().flatten();
                    if ticket.get() != generation {
                        return;
                    }
                    match seconds {
                        None => toast(gettext("The video could not be read")),
                        Some(seconds) => show_video(path, seconds, size),
                    }
                });
            } else if PHOTO_TYPES.contains(&mime.as_str()) {
                if size > STATUS_PHOTO_MAX_BYTES {
                    toast(
                        gettext("The photo is larger than {size} MB")
                            .replace("{size}", &megabytes(STATUS_PHOTO_MAX_BYTES)),
                    );
                    return;
                }
                let delivered = Rc::new(Cell::new(false));
                let flag = Rc::clone(&delivered);
                let show_photo = Rc::clone(&show_photo);
                crate::native_media_widgets::decode_viewer_photo(
                    path,
                    1920,
                    1920,
                    &decode,
                    move |texture| {
                        flag.set(true);
                        show_photo(texture);
                    },
                );
                let (toast, ticket) = (Rc::clone(&toast), Rc::clone(&ticket));
                glib::timeout_add_seconds_local_once(PHOTO_DECODE_SECS, move || {
                    if !delivered.get() && ticket.get() == generation {
                        toast(gettext("That file is not a readable photo"));
                    }
                });
            } else {
                toast(gettext("Choose a JPEG, PNG or WebP photo, or a video"));
            }
        })
    };

    // The file picker.
    let choose: Rc<dyn Fn()> = {
        let (accept, window) = (Rc::clone(&accept), parent.clone());
        Rc::new(move || {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(&gettext("Photos and videos")));
            for mime in PHOTO_TYPES.iter().chain(VIDEO_TYPES.iter()) {
                filter.add_mime_type(mime);
            }
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let chooser = gtk::FileDialog::builder().filters(&filters).build();
            let accept = Rc::clone(&accept);
            chooser.open(Some(&window), gio::Cancellable::NONE, move |result| {
                if let Some(path) = result.ok().and_then(|file| file.path()) {
                    accept(path);
                }
            });
        })
    };
    {
        let choose = Rc::clone(&choose);
        pick.connect_clicked(move |_| choose());
    }
    {
        let choose = Rc::clone(&choose);
        another.connect_clicked(move |_| choose());
    }

    {
        let (dialog, privacy, contacts, refresh, content) = (
            dialog.downgrade(),
            Rc::clone(&privacy),
            Rc::clone(&contacts),
            Rc::clone(&refresh),
            privacy_content.downgrade(),
        );
        let on_privacy: Rc<dyn Fn(StatusPrivacy)> = Rc::from(context.on_privacy);
        privacy_button.connect_clicked(move |_| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let current = privacy.borrow().clone();
            let (privacy, refresh, content, on_privacy) = (
                Rc::clone(&privacy),
                Rc::clone(&refresh),
                content.clone(),
                Rc::clone(&on_privacy),
            );
            show_status_privacy(&dialog, Rc::clone(&contacts), current, move |choice| {
                // Opening and closing the dialog must not pin the audience:
                // until it is changed here it follows the phone.
                if *privacy.borrow() != choice {
                    on_privacy(choice.clone());
                }
                if let Some(content) = content.upgrade() {
                    content.set_label(&summary(&choice));
                }
                *privacy.borrow_mut() = choice;
                refresh();
            });
        });
    }

    // Closing stops what is still loading or converting.
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let cancelled = Arc::clone(&cancelled);
        let (ticket, decode, video) = (Rc::clone(&ticket), decode.clone(), video.downgrade());
        let on_closed = context.on_closed;
        dialog.connect_closed(move |_| {
            cancelled.store(true, Ordering::Release);
            on_closed();
            ticket.set(ticket.get().wrapping_add(1));
            decode.cancel();
            if let Some(video) = video.upgrade() {
                video.set_file(None::<&gio::File>);
            }
        });
    }
    {
        let dialog = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }

    let on_post = Rc::new(on_post);
    {
        let (dialog, buffer, chosen, caption, background, toast, privacy) = (
            dialog.downgrade(),
            text_view.buffer(),
            Rc::clone(&chosen),
            caption.downgrade(),
            Rc::clone(&background),
            Rc::clone(&toast),
            Rc::clone(&privacy),
        );
        let (range, duration, on_post, muted) = (
            Rc::clone(&range),
            Rc::clone(&duration),
            Rc::clone(&on_post),
            Rc::clone(&muted),
        );
        // What stays locked while a video is being converted.
        let locked: [gtk::glib::WeakRef<gtk::Widget>; 3] = [
            stack.upcast_ref::<gtk::Widget>().downgrade(),
            switcher.upcast_ref::<gtk::Widget>().downgrade(),
            privacy_button.upcast_ref::<gtk::Widget>().downgrade(),
        ];
        let (video, progress_box, progress_bar, refresh) = (
            video.downgrade(),
            progress_box.downgrade(),
            progress_bar.downgrade(),
            Rc::clone(&refresh),
        );
        let drafts_dir = context.drafts_dir;
        share.connect_clicked(move |button| {
            let audience = privacy.borrow().audience();
            let post = if stack.visible_child_name().as_deref() == Some("media") {
                let caption_text = caption
                    .upgrade()
                    .map(|caption| caption.text().to_string())
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty());
                match &*chosen.borrow() {
                    Chosen::Nothing => None,
                    Chosen::Video(path) => {
                        let (start, end) = range.get();
                        // A hair under the limit: the length is rounded up to
                        // whole seconds when posted.
                        let longest = f64::from(STATUS_VIDEO_MAX_SECONDS);
                        let cut = crate::video_transcode::Cut {
                            start,
                            end: end.min(start + longest - 0.1),
                            mute: muted.get(),
                            quality: crate::video_transcode::Quality::STATUS,
                        };
                        let whole = !cut.mute
                            && start < 0.05
                            && end > duration.get() - 0.05
                            && duration.get() <= longest;
                        let Some(dest) = draft_path(&drafts_dir, "mp4") else {
                            toast(gettext("The video could not be converted"));
                            return;
                        };
                        // Checking and converting take a while: do both off
                        // the UI thread and post when the file is ready.
                        let source = path.clone();
                        let target = dest.clone();
                        let stop = Arc::clone(&cancelled);
                        let (sender, receiver) = async_channel::unbounded();
                        let spawned = std::thread::Builder::new()
                            .name("zaptide-video-convert".into())
                            .spawn(move || {
                                let fits = std::fs::metadata(&source)
                                    .is_ok_and(|meta| meta.len() <= STATUS_VIDEO_MAX_BYTES);
                                let ready = if whole
                                    && fits
                                    && crate::video_transcode::is_whatsapp_ready(&source)
                                {
                                    Some(source)
                                } else {
                                    crate::video_transcode::transcode(
                                        &source,
                                        &target,
                                        cut,
                                        &stop,
                                        |done| {
                                            let _ =
                                                sender.send_blocking(VideoStep::Converting(done));
                                        },
                                    )
                                    .ok()
                                    .map(|()| target)
                                };
                                let _ = sender.send_blocking(VideoStep::Done(ready));
                            });
                        if spawned.is_err() {
                            toast(gettext("The video could not be converted"));
                            return;
                        }
                        button.set_sensitive(false);
                        for widget in locked.iter().filter_map(|widget| widget.upgrade()) {
                            widget.set_sensitive(false);
                        }
                        let (dialog, toast, on_post) =
                            (dialog.clone(), Rc::clone(&toast), Rc::clone(&on_post));
                        let (video, progress_box, progress_bar, refresh) = (
                            video.clone(),
                            progress_box.clone(),
                            progress_bar.clone(),
                            Rc::clone(&refresh),
                        );
                        let locked = locked.clone();
                        let cancelled = Arc::clone(&cancelled);
                        glib::spawn_future_local(async move {
                            let mut ready = None;
                            while let Ok(step) = receiver.recv().await {
                                match step {
                                    VideoStep::Converting(done) => {
                                        if let Some(progress) = progress_box.upgrade()
                                            && !progress.is_visible()
                                        {
                                            progress.set_visible(true);
                                            if let Some(stream) = video
                                                .upgrade()
                                                .and_then(|video| video.media_stream())
                                            {
                                                stream.pause();
                                            }
                                        }
                                        if let Some(bar) = progress_bar.upgrade() {
                                            bar.set_fraction(done);
                                        }
                                    }
                                    VideoStep::Done(path) => ready = path,
                                }
                            }
                            if cancelled.load(Ordering::Acquire) {
                                let _ = std::fs::remove_file(&dest);
                                return;
                            }
                            let size = ready
                                .as_ref()
                                .and_then(|path| std::fs::metadata(path).ok())
                                .map(|meta| meta.len());
                            let problem = match (ready, size) {
                                (Some(path), Some(size)) if size <= STATUS_VIDEO_MAX_BYTES => {
                                    on_post(StatusPost::Media {
                                        path,
                                        caption: caption_text,
                                        video: true,
                                        audience,
                                    });
                                    if let Some(dialog) = dialog.upgrade() {
                                        dialog.close();
                                    }
                                    return;
                                }
                                (Some(_), Some(_)) => gettext("The video is larger than {size} MB")
                                    .replace("{size}", &megabytes(STATUS_VIDEO_MAX_BYTES)),
                                _ => gettext("The video could not be converted"),
                            };
                            let _ = std::fs::remove_file(&dest);
                            if let Some(progress) = progress_box.upgrade() {
                                progress.set_visible(false);
                            }
                            for widget in locked.iter().filter_map(|widget| widget.upgrade()) {
                                widget.set_sensitive(true);
                            }
                            refresh();
                            toast(problem);
                        });
                        return;
                    }
                    Chosen::Photo => {
                        // Photos always go through the editor's render: it
                        // applies the file's orientation and the size cap.
                        let rendered = draft_path(&drafts_dir, "png").zip(editor.render());
                        let Some((dest, texture)) = rendered else {
                            toast(gettext("The photo could not be prepared"));
                            return;
                        };
                        // Compressing a large photo takes a moment: do it off
                        // the UI thread and post when the file is written.
                        let target = dest.clone();
                        let (sender, receiver) = async_channel::bounded(1);
                        let spawned = std::thread::Builder::new()
                            .name("zaptide-photo-export".into())
                            .spawn(move || {
                                let _ = sender.send_blocking(texture.save_to_png(&target).is_ok());
                            });
                        if spawned.is_err() {
                            toast(gettext("The photo could not be prepared"));
                            return;
                        }
                        button.set_sensitive(false);
                        for widget in locked.iter().filter_map(|widget| widget.upgrade()) {
                            widget.set_sensitive(false);
                        }
                        let (dialog, toast, on_post) =
                            (dialog.clone(), Rc::clone(&toast), Rc::clone(&on_post));
                        let (locked, refresh) = (locked.clone(), Rc::clone(&refresh));
                        let cancelled = Arc::clone(&cancelled);
                        glib::spawn_future_local(async move {
                            let saved = receiver.recv().await.unwrap_or(false);
                            if cancelled.load(Ordering::Acquire) {
                                let _ = std::fs::remove_file(&dest);
                                return;
                            }
                            if saved {
                                on_post(StatusPost::Media {
                                    path: dest,
                                    caption: caption_text,
                                    video: false,
                                    audience,
                                });
                                if let Some(dialog) = dialog.upgrade() {
                                    dialog.close();
                                }
                                return;
                            }
                            let _ = std::fs::remove_file(&dest);
                            for widget in locked.iter().filter_map(|widget| widget.upgrade()) {
                                widget.set_sensitive(true);
                            }
                            refresh();
                            toast(gettext("The photo could not be prepared"));
                        });
                        return;
                    }
                }
            } else {
                let (start, end) = (buffer.start_iter(), buffer.end_iter());
                let text = buffer.text(&start, &end, true).trim().to_owned();
                (!text.is_empty()).then(|| StatusPost::Text {
                    text,
                    background: background.get(),
                    audience,
                })
            };
            if let Some(post) = post {
                on_post(post);
            }
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }
    dialog.present(Some(parent));
    // Typing starts right away on the text page.
    let text_view = text_view.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(text_view) = text_view.upgrade() {
            text_view.grab_focus();
        }
    });
}
