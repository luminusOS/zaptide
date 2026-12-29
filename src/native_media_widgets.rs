//! Reusable GTK widgets for message media and decorations.

use std::{sync::atomic::AtomicUsize, thread};

use gtk4::{self as gtk, gdk, glib, prelude::*};
use libadwaita as adw;

pub(crate) mod text_bubble;

use crate::{
    model::{Content, Message},
    native_media::{
        DecodeToken, NativeMediaAction, NativeMediaContent, ThumbnailResult, attachment_action,
        project_content,
    },
};

const MAX_ACTIVE_THUMBNAIL_DECODES: usize = 2;
static ACTIVE_THUMBNAIL_DECODES: AtomicUsize = AtomicUsize::new(0);

struct ThumbnailDecodePermit {
    _permit: crate::shared_resource::Permit<'static>,
}

impl ThumbnailDecodePermit {
    fn acquire() -> Option<Self> {
        crate::shared_resource::Permit::acquire(
            &ACTIVE_THUMBNAIL_DECODES,
            MAX_ACTIVE_THUMBNAIL_DECODES,
        )
        .map(|permit| Self { _permit: permit })
    }
}

/// A message's embedded thumbnail as a texture, or `None` when it is not a
/// small JPEG, PNG, or WebP image.
pub(crate) fn inline_thumbnail_texture(bytes: &[u8]) -> Option<gdk::Texture> {
    decoded_texture(crate::native_media::decode_inline_thumbnail(bytes))
}

/// A saved profile picture as a texture, decoded under the same bounds as
/// embedded thumbnails.
pub(crate) fn avatar_texture(path: &std::path::Path) -> Option<gdk::Texture> {
    decoded_texture(crate::native_media::decode_avatar_file(path))
}

pub(crate) fn decode_avatar_async(
    path: std::path::PathBuf,
    current: crate::native_media::DecodeTicket,
    done: impl FnOnce(Option<gdk::Texture>) + 'static,
) {
    let decoding = current.clone();
    let result = gtk::gio::spawn_blocking(move || {
        decoding
            .is_current()
            .then(|| crate::native_media::decode_avatar_file(&path))
    });
    glib::spawn_future_local(async move {
        let decoded = result.await.ok().flatten();
        if current.is_current() {
            done(decoded.and_then(decoded_texture));
        }
    });
}

fn decoded_texture(result: ThumbnailResult) -> Option<gdk::Texture> {
    let ThumbnailResult::Image(image) = result else {
        return None;
    };
    let stride = image.width as usize * 4;
    Some(
        gdk::MemoryTexture::new(
            i32::try_from(image.width).ok()?,
            i32::try_from(image.height).ok()?,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(image.rgba),
            stride,
        )
        .upcast(),
    )
}

/// Trailing upload progress ring on a document card, shown in place of the
/// open/save buttons while the document is being sent.
pub struct DocumentUploadIndicator {
    actions: gtk::Box,
    ring: gtk::DrawingArea,
    fraction: std::rc::Rc<std::cell::Cell<f64>>,
}

impl DocumentUploadIndicator {
    pub(crate) fn new(
        actions: gtk::Box,
        ring: gtk::DrawingArea,
        fraction: std::rc::Rc<std::cell::Cell<f64>>,
    ) -> Self {
        Self {
            actions,
            ring,
            fraction,
        }
    }

    pub fn set_progress(&self, percent: Option<u8>) {
        let uploading = percent.is_some();
        self.actions.set_visible(!uploading);
        self.ring.set_visible(uploading);
        if let Some(percent) = percent {
            self.fraction.set(f64::from(percent) / 100.0);
            let label = crate::i18n::gettext("Sending: {percent}%")
                .replace("{percent}", &percent.to_string());
            self.ring.set_tooltip_text(Some(&label));
            self.ring.update_property(&[
                gtk::accessible::Property::Label(&label),
                gtk::accessible::Property::ValueMin(0.0),
                gtk::accessible::Property::ValueMax(100.0),
                gtk::accessible::Property::ValueNow(f64::from(percent)),
            ]);
            self.ring.queue_draw();
        }
    }

    #[cfg(test)]
    pub(crate) fn actions_visible(&self) -> bool {
        self.actions.is_visible()
    }

    #[cfg(test)]
    pub(crate) fn ring_visible(&self) -> bool {
        self.ring.is_visible()
    }

    #[cfg(test)]
    pub(crate) fn ring_size(&self) -> (i32, i32) {
        (self.ring.content_width(), self.ring.content_height())
    }
}

/// GTK media row. Attachment actions are forwarded by button callbacks.
pub struct NativeMediaWidget {
    pub widget: gtk::Box,
    pub decode_token: DecodeToken,
    pub sticker_sound: Option<StickerSoundButton>,
    pub document_upload: Option<DocumentUploadIndicator>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PlaybackProjection {
    Native { looping: bool },
    Fallback,
    None,
}

mod audio;
mod cards;
mod clipboard_image;
mod contacts;
mod flexible_width;
mod photo;
mod poll;
mod sticker;
mod video_stream;
pub(crate) mod viewer;
mod widget;
mod zoom;
mod zoom_canvas;

/// Decodes a photo for a full-panel viewer away from the UI thread, scaled to
/// fit `width` by `height`. `done` runs on the main thread only when the
/// decode succeeded and `token` has not issued a newer one since.
pub(crate) fn decode_viewer_photo(
    path: std::path::PathBuf,
    width: u32,
    height: u32,
    token: &DecodeToken,
    done: impl FnOnce(gdk::Texture) + 'static,
) {
    photo::decode_photo(path, width, height, token, done);
}

pub(crate) fn copy_image(path: std::path::PathBuf, clipboard: &gdk::Clipboard) {
    let hold = crate::media_retention::hold([path.clone()]);
    let request = clipboard_image::ImageCopy::new(clipboard);
    photo::decode_photo(path, 8000, 8000, &DecodeToken::default(), move |texture| {
        request.finish(&texture);
        drop(hold);
    });
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod playback_tests;
#[cfg(test)]
mod poll_tests;

pub use audio::{AudioControls, RecordingMeter};
pub(crate) use contacts::contact_preview;
pub use photo::{build_album_widget, show_in_folder};
pub(crate) use poll::PollChoices;
pub(crate) use sticker::{
    StickerAnimation, StickerSoundButton, decode_lottie_preview, decode_sticker_file,
};
pub(crate) use video_stream::VideoStream;
#[cfg(test)]
pub use widget::build_media_widget_with_action;
pub(crate) use widget::build_media_widget_with_poll_choices;

use cards::{
    ListChoiceSection, add_formatted_label, add_label, decode_preview_async, link_button,
    link_card, location_card, reply_button, show_list_choices,
};
use photo::{append_photo, append_video, document_card};
use sticker::append_sticker;
use widget::{playback_projection, refuse_link};

pub(crate) use cards::open_web_link;

#[cfg(test)]
mod tests {
    fn was(json: &str) -> Vec<u8> {
        use std::io::Write;
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        archive
            .start_file("animation.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(json.as_bytes()).unwrap();
        archive.finish().unwrap().into_inner()
    }

    #[test]
    fn lottie_sticker_archive_renders_bounded_frames() {
        let json = r#"{"v":"5.7.6","fr":10,"ip":0,"op":3,"w":64,"h":64,"layers":[{"ty":4,"ind":1,"ip":0,"op":3,"shapes":[{"ty":"rc","p":{"a":0,"k":[32,32]},"s":{"a":0,"k":[30,30]},"r":{"a":0,"k":0}},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}}]}]}"#;
        let json = json.replace(
            r#""p":{"a":0,"k":[32,32]}"#,
            r#""p":{"a":1,"k":[{"t":0,"s":[20,32],"e":[44,32]},{"t":3,"s":[44,32]}]}"#,
        );
        let frames = super::sticker::decode_sticker(&was(&json), || true).expect("rendered");
        assert_eq!(frames.len(), 3);
        assert!(
            frames[0]
                .texture_rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 0)
        );
        assert_ne!(frames[0].texture_rgba, frames[2].texture_rgba);
        assert!(
            frames
                .iter()
                .all(|frame| frame.width <= 160 && frame.height <= 160)
        );
        assert!(super::sticker::decode_sticker(&was(&json), || false).is_none());
    }

    #[test]
    fn lottie_stickers_accept_boolean_split_positions() {
        let json = r#"{"fr":10,"ip":0,"op":3,"w":64,"h":64,"layers":[{"ty":4,"ind":1,"ip":0,"op":3,"ks":{"p":{"s":true,"x":{"a":0,"k":0},"y":{"a":1,"k":[{"t":0,"s":[0],"e":[20]},{"t":3,"s":[20]}]}}},"shapes":[{"ty":"rc","p":{"a":0,"k":[32,20]},"s":{"a":0,"k":[20,20]},"r":{"a":0,"k":0}},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}}]}]}"#;
        let numeric = super::sticker::decode_sticker(&was(&json.replace("true", "1")), || true)
            .expect("numeric split position renders");
        let boolean = super::sticker::decode_sticker(&was(json), || true)
            .expect("boolean split position renders");
        assert_eq!(boolean.len(), 3);
        assert_ne!(boolean[0].texture_rgba, boolean[2].texture_rgba);
        for (boolean, numeric) in boolean.iter().zip(&numeric) {
            assert_eq!(boolean.texture_rgba, numeric.texture_rgba);
        }
    }

    #[test]
    fn lottie_stickers_still_reject_position_expressions() {
        let json = r#"{"fr":10,"ip":0,"op":3,"w":64,"h":64,"layers":[{"ty":4,"ind":1,"ip":0,"op":3,"ks":{"p":{"a":0,"k":[0,0],"x":"time * 10"}},"shapes":[]}]}"#;
        assert!(super::sticker::decode_sticker(&was(json), || true).is_none());
    }

    #[test]
    fn lottie_sticker_rejects_invalid_or_excessive_animation() {
        assert!(super::sticker::decode_sticker(&was("not json"), || true).is_none());
        let excessive = r#"{"fr":30,"ip":0,"op":999999,"w":64,"h":64,"layers":[]}"#;
        assert!(super::sticker::decode_sticker(&was(excessive), || true).is_none());
        assert!(
            super::sticker::decode_sticker(&was(&" ".repeat(1024 * 1024 + 1)), || true).is_none()
        );
        let repeater = r#"{"fr":30,"ip":0,"op":30,"w":64,"h":64,"layers":[{"ty":4,"shapes":[{"ty":"rp","c":{"a":0,"k":1000000000}}]}]}"#;
        assert!(super::sticker::decode_sticker(&was(repeater), || true).is_none());
        let cycle = r#"{"fr":30,"ip":0,"op":30,"w":64,"h":64,"layers":[{"ty":0,"refId":"a"}],"assets":[{"id":"a","layers":[{"ty":0,"refId":"a"}]}]}"#;
        assert!(super::sticker::decode_sticker(&was(cycle), || true).is_none());
    }

    fn gif(frames: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for index in 0..frames {
                let pixel = image::Rgba([(index * 7) as u8, 0, 0, 255]);
                let frame = image::Frame::from_parts(
                    image::RgbaImage::from_pixel(320, 320, pixel),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(50, 1),
                );
                encoder.encode_frame(frame).expect("frame");
            }
        }
        bytes
    }

    #[test]
    fn animated_stickers_keep_their_frames_within_the_cap() {
        let frames = super::sticker::decode_sticker(&gif(3), || true).expect("decoded");
        assert_eq!(frames.len(), 3);
        assert!(
            frames
                .iter()
                .all(|frame| frame.width == super::sticker::STICKER_SIZE)
        );
        assert_eq!(frames[0].delay_ms, 50);

        let frames = super::sticker::decode_sticker(&gif(200), || true).expect("decoded");
        assert!(frames.len() <= super::sticker::MAX_STICKER_FRAMES);
        let total: u32 = frames.iter().map(|frame| frame.delay_ms).sum();
        assert_eq!(total, 200 * 50, "merged frames keep the clip's length");
    }

    #[test]
    fn oversized_or_cancelled_stickers_are_not_decoded() {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for _ in 0..2 {
                let frame = image::Frame::new(image::RgbaImage::new(9_000, 1));
                encoder.encode_frame(frame).expect("frame");
            }
        }
        assert!(super::sticker::decode_sticker(&bytes, || true).is_none());
        assert!(super::sticker::decode_sticker(&gif(3), || false).is_none());
    }

    use std::path::PathBuf;

    use super::*;
    use crate::model::{Delivery, Media, MediaState, Reaction};

    pub(super) fn message(content: Content) -> Message {
        Message {
            id: "message-id".into(),
            chat: "chat-id".into(),
            sender: "sender-id".into(),
            sender_name: None,
            from_me: false,
            timestamp: 0,
            content,
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    fn media(path: Option<&str>, state: MediaState) -> Media {
        Media {
            mime: "image/jpeg".into(),
            size: 12,
            width: Some(2),
            height: Some(2),
            path: path.map(PathBuf::from),
            state,
            view_once: false,
        }
    }

    #[test]
    fn widget_projection_covers_safe_content_categories() {
        let examples = [
            message(Content::Video {
                media: media(None, MediaState::Idle),
                seconds: None,
                gif: false,
                caption: None,
            }),
            message(Content::Sticker {
                media: media(None, MediaState::Idle),
                animated: true,
                audio: None,
            }),
            message(Content::Contact {
                display_name: "Contact name".into(),
                vcard: "private vcard".into(),
            }),
            message(Content::Location {
                latitude: 1.0,
                longitude: 2.0,
                name: Some("Place".into()),
                address: None,
            }),
            message(Content::Poll {
                question: "Question".into(),
                options: vec!["Option".into()],
                state: Default::default(),
            }),
            message(Content::Unsupported {
                what: "private protocol data".into(),
            }),
        ];
        for message in examples {
            let projection = project_content(&message);
            assert!(!format!("{projection:?}").contains("private"));
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn quiz_vote_requires_selection_and_dispatches_the_selected_option() {
        use std::{cell::RefCell, rc::Rc};
        gtk::init().unwrap();
        adw::init().unwrap();
        let message = message(Content::Poll {
            question: "Question".into(),
            options: vec!["A".into(), "B".into()],
            state: crate::model::PollState {
                quiz: true,
                can_vote: true,
                selectable: 1,
                ..Default::default()
            },
        });
        let actions = Rc::new(RefCell::new(Vec::new()));
        let captured = actions.clone();
        let widget = build_media_widget_with_action(&message, move |action| {
            captured.borrow_mut().push(action)
        });
        let mut child = widget.widget.first_child();
        let mut choices = Vec::new();
        let mut vote = None;
        while let Some(current) = child {
            child = current.next_sibling();
            if let Ok(button) = current.clone().downcast::<gtk::CheckButton>() {
                choices.push(button);
            } else if let Ok(button) = current.downcast::<gtk::Button>() {
                vote = Some(button);
            }
        }
        let vote = vote.unwrap();
        assert!(!vote.is_sensitive());
        choices[1].set_active(true);
        assert!(vote.is_sensitive());
        vote.emit_clicked();
        assert!(matches!(
            &actions.borrow()[0],
            NativeMediaAction::VoteQuiz { choice: 1, .. }
        ));
    }

    /// Fictional contact-card rendering and action checks, no account/backend access.
    #[test]
    #[ignore = "needs a display"]
    fn render_contact_cards() {
        use std::{cell::RefCell, rc::Rc};
        gtk::init().unwrap();
        adw::init().unwrap();
        let dir = PathBuf::from(std::env::var("RENDER_DIR").unwrap());
        let one = crate::contact_cards::ContactCard::from_saved(
            "15555550123@s.whatsapp.net",
            "Ada Example",
        )
        .unwrap();
        let many = format!(
            "{}BEGIN:VCARD\nVERSION:4.0\nFN:Éva Example with a long contact name that should wrap on narrow windows\nTEL;VALUE=uri:tel:+15555550124\nTEL;TYPE=HOME:555-0125\nEND:VCARD\n",
            one.vcard
        );
        let actions = Rc::new(RefCell::new(Vec::new()));
        let context = gtk::glib::MainContext::default();
        for (name, scheme, vcard) in [
            (
                "contact-light",
                adw::ColorScheme::ForceLight,
                one.vcard.clone(),
            ),
            ("contact-dark", adw::ColorScheme::ForceDark, many),
        ] {
            adw::StyleManager::default().set_color_scheme(scheme);
            let captured = actions.clone();
            let rendered = build_media_widget_with_action(
                &message(Content::Contact {
                    display_name: "Fixture contact".into(),
                    vcard,
                }),
                move |action| captured.borrow_mut().push(action),
            );
            let frame = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .margin_top(24)
                .margin_bottom(24)
                .margin_start(24)
                .margin_end(24)
                .build();
            frame.append(&rendered.widget);
            let window = adw::Window::builder()
                // Narrow phone width: card actions must wrap rather than widen the bubble.
                .default_width(300)
                .default_height(500)
                .content(&frame)
                .build();
            window.present();
            let end = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < end {
                context.iteration(false);
            }
            let paintable = gtk::WidgetPaintable::new(Some(&window));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(
                &snapshot,
                f64::from(window.width()),
                f64::from(window.height()),
            );
            let node = snapshot.to_node().unwrap();
            let texture = window
                .native()
                .unwrap()
                .renderer()
                .unwrap()
                .render_texture(&node, None);
            let path = dir.join(format!("{name}.png"));
            std::fs::write(&path, texture.save_to_png_bytes()).unwrap();
            assert!(path.is_file(), "render artifact must exist");
            fn activate(widget: &gtk::Widget) {
                if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                    button.emit_clicked();
                }
                let mut child = widget.first_child();
                while let Some(widget) = child {
                    activate(&widget);
                    child = widget.next_sibling();
                }
            }
            activate(rendered.widget.upcast_ref());
            window.close();
        }
        let actions = actions.borrow();
        assert!(actions.iter().any(|action| matches!(action, NativeMediaAction::CopyContactPhone(number) if number == "+15555550123")));
        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(action, NativeMediaAction::MessageContact { .. }))
                .count(),
            2,
            "Only Ada's explicit WhatsApp ID gets a Message action, once per rendering"
        );
        assert!(actions.iter().any(|action| matches!(action, NativeMediaAction::OpenContact(card) if card.name == "Ada Example")));
    }

    /// Renders an album of seven photos and a store template to PNGs under
    /// `$RENDER_DIR`. Run under a display:
    /// `RENDER_DIR=/tmp/zaptide .github/tests/run-wayland cargo test render_album -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a display"]
    fn render_album_and_template() {
        gtk::init().expect("display");
        adw::init().expect("libadwaita");
        let dir = PathBuf::from(std::env::var("RENDER_DIR").expect("RENDER_DIR"));
        std::fs::create_dir_all(&dir).unwrap();
        let photos = |count: usize| -> Vec<Message> {
            (0..count)
                .map(|index| {
                    let mut photo = message(Content::Image {
                        caption: None,
                        media: media(None, MediaState::Idle),
                    });
                    photo.id = format!("photo-{index}");
                    photo
                })
                .collect()
        };
        let template = message(Content::Template {
            text: "Hello, *Customer*! Your *order* is scheduled for _01/01_.\n\
                   - ~cancelada~ não\n> citação"
                .into(),
            footer: Some("Store".into()),
            links: vec![crate::model::TemplateLink {
                label: "Assembly status".into(),
                url: "https://example.com/status".into(),
            }],
        });
        let widgets = [
            ("album-7", build_album_widget(&photos(7), |_| {}).widget),
            ("album-4", build_album_widget(&photos(4), |_| {}).widget),
            (
                "template",
                build_media_widget_with_action(&template, |_| {}).widget,
            ),
        ];
        let context = gtk::glib::MainContext::default();
        for (name, widget) in widgets {
            let window = gtk::Window::builder()
                .default_width(340)
                .default_height(360)
                .child(&widget)
                .build();
            window.present();
            let end = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < end {
                context.iteration(false);
            }
            let paintable = gtk::WidgetPaintable::new(Some(&window));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, 340.0, 360.0);
            let node = snapshot.to_node().expect("rendered node");
            let renderer = window.native().and_then(|native| native.renderer());
            let texture = renderer.expect("renderer").render_texture(&node, None);
            texture
                .save_to_png(dir.join(format!("{name}.png")))
                .unwrap();
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn template_buttons_open_only_web_links() {
        gtk::init().expect("display");
        adw::init().expect("libadwaita");
        let urls = [
            ("https://example.com/status", true),
            ("file:///etc/passwd", false),
            ("smb://server/share", false),
            ("javascript:alert(1)", false),
        ];
        let template = message(Content::Template {
            text: "Fixture".into(),
            footer: None,
            links: urls
                .iter()
                .map(|(url, _)| crate::model::TemplateLink {
                    label: "Open".into(),
                    url: (*url).into(),
                })
                .collect(),
        });
        let widget = build_media_widget_with_action(&template, |_| {}).widget;
        let mut buttons = Vec::new();
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(button) = current.downcast_ref::<gtk::Button>() {
                buttons.push((
                    button.tooltip_text().unwrap_or_default().to_string(),
                    button.is_sensitive(),
                ));
            }
            child = current.next_sibling();
        }
        let expected: Vec<(String, bool)> = urls
            .iter()
            .map(|(url, enabled)| {
                let tooltip = if *enabled {
                    (*url).to_owned()
                } else {
                    format!("This link can't be opened\n{url}")
                };
                (tooltip, *enabled)
            })
            .collect();
        assert_eq!(buttons, expected);
    }

    #[test]
    fn photos_keep_their_shape_within_the_frame() {
        assert_eq!(super::photo::photo_size(Some(4000), Some(3000)), (300, 225));
        assert_eq!(super::photo::photo_size(Some(1080), Some(1920)), (169, 300));
        assert_eq!(super::photo::photo_size(Some(3000), Some(100)), (300, 100));
        assert_eq!(super::photo::photo_size(None, Some(10)), (300, 300));
    }

    #[test]
    fn attachment_activation_returns_only_typed_safe_actions() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let ready = message(Content::Image {
            media: media(Some(file.path().to_str().unwrap()), MediaState::Idle),
            caption: None,
        });
        assert!(matches!(
            attachment_action(&ready),
            Some(NativeMediaAction::Open(_))
        ));

        let removed = message(Content::Image {
            media: media(Some("/nonexistent/zaptide/photo.jpg"), MediaState::Idle),
            caption: None,
        });
        assert!(matches!(
            attachment_action(&removed),
            Some(NativeMediaAction::Download { .. })
        ));

        let downloading = message(Content::Image {
            media: media(None, MediaState::Downloading),
            caption: None,
        });
        assert_eq!(attachment_action(&downloading), None);

        let idle = message(Content::Image {
            media: media(None, MediaState::Idle),
            caption: None,
        });
        assert!(matches!(
            attachment_action(&idle),
            Some(NativeMediaAction::Download { .. })
        ));
    }

    #[test]
    fn playback_projection_selects_controls_only_for_local_supported_media() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut playable = media(Some(file.path().to_str().unwrap()), MediaState::Idle);
        playable.mime = "video/mp4".into();
        let video = message(Content::Video {
            media: playable,
            seconds: Some(3),
            gif: false,
            caption: None,
        });
        assert_eq!(
            playback_projection(&video),
            PlaybackProjection::Native { looping: false }
        );

        let mut gif_media = media(Some(file.path().to_str().unwrap()), MediaState::Idle);
        gif_media.mime = "image/gif".into();
        let gif = message(Content::Video {
            media: gif_media,
            seconds: None,
            gif: true,
            caption: None,
        });
        assert_eq!(
            playback_projection(&gif),
            PlaybackProjection::Native { looping: true }
        );

        let mut unsupported = media(Some(file.path().to_str().unwrap()), MediaState::Idle);
        unsupported.mime = "video/x-unsupported".into();
        let video = message(Content::Video {
            media: unsupported,
            seconds: None,
            gif: false,
            caption: None,
        });
        assert_eq!(playback_projection(&video), PlaybackProjection::Fallback);
    }

    #[test]
    fn videos_without_a_local_file_fall_back_and_stickers_never_play_as_video() {
        let video = message(Content::Video {
            media: media(None, MediaState::Idle),
            seconds: None,
            gif: true,
            caption: None,
        });
        assert_eq!(playback_projection(&video), PlaybackProjection::Fallback);

        let sticker = message(Content::Sticker {
            media: media(None, MediaState::Idle),
            animated: true,
            audio: None,
        });
        assert_eq!(playback_projection(&sticker), PlaybackProjection::None);
    }

    #[test]
    fn reactions_are_projected_with_count_and_selection() {
        let mut message = message(Content::text("hello"));
        message.reactions = vec![
            Reaction {
                sender: "a".into(),
                from_me: false,
                emoji: "👍".into(),
                count: None,
            },
            Reaction {
                sender: "b".into(),
                from_me: true,
                emoji: "👍".into(),
                count: None,
            },
        ];
        let projected = project_content(&message);
        assert_eq!(projected.reactions[0].count, 2);
        assert!(projected.reactions[0].selected);
    }
}
