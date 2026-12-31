//! Privacy-safe, toolkit-independent presentation for native message rows.

use std::{
    fmt,
    io::Cursor,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::model::{Content, MediaState, Message};

/// Maximum encoded bytes accepted by the thumbnail decoder.
pub const MAX_THUMBNAIL_INPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum edge length accepted from untrusted image metadata.
pub const MAX_THUMBNAIL_DIMENSION: u32 = 8_192;
/// Maximum decoded pixels accepted before allocating an output image.
pub const MAX_THUMBNAIL_PIXELS: u64 = 32 * 1024 * 1024;
/// Maximum edge length of generated thumbnail pixels.
pub const MAX_THUMBNAIL_EDGE: u32 = 512;
/// Maximum encoded bytes kept from a message's embedded thumbnail.
pub const MAX_INLINE_THUMBNAIL_BYTES: usize = 256 * 1024;
/// Maximum encoded bytes read from a saved profile picture.
pub const MAX_AVATAR_FILE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum edge length of an embedded message thumbnail. Embedded thumbnails
/// and profile pictures decode on the GTK thread, so they get tighter bounds
/// than file previews.
pub const MAX_INLINE_THUMBNAIL_DIMENSION: u32 = 1_024;
/// Maximum decoded pixels of an embedded message thumbnail.
pub const MAX_INLINE_THUMBNAIL_PIXELS: u64 = 1024 * 1024;
/// Maximum edge length of a saved profile picture.
pub const MAX_AVATAR_DIMENSION: u32 = 2_048;
/// Maximum decoded pixels of a saved profile picture.
pub const MAX_AVATAR_PIXELS: u64 = 4 * 1024 * 1024;

/// Still-image bytes or explicit placeholder for content this helper will not decode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ThumbnailResult {
    Image(DecodedThumbnail),
    Placeholder(ThumbnailPlaceholder),
}

/// Bounded RGBA thumbnail, safe to hand to a native image widget.
#[derive(Clone, Eq, PartialEq)]
pub struct DecodedThumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl fmt::Debug for DecodedThumbnail {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DecodedThumbnail")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("rgba_bytes", &self.rgba.len())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThumbnailPlaceholder {
    DecodeFailed,
    TooLarge,
}

/// Decode a still JPEG, PNG, or WebP image under encoded-size, dimension,
/// allocation, and output bounds. Other formats, animated images, and video
/// intentionally return placeholders rather than decoding frames.
pub fn decode_thumbnail(bytes: &[u8]) -> ThumbnailResult {
    if bytes.len() > MAX_THUMBNAIL_INPUT_BYTES {
        return ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge);
    }
    let Some(format) = inline_image_format(bytes) else {
        return ThumbnailResult::Placeholder(ThumbnailPlaceholder::DecodeFailed);
    };
    match decode_bounded(bytes, format, MAX_THUMBNAIL_DIMENSION, MAX_THUMBNAIL_PIXELS) {
        Ok(decoded) => rgba_result(
            decoded
                .thumbnail(MAX_THUMBNAIL_EDGE, MAX_THUMBNAIL_EDGE)
                .to_rgba8(),
        ),
        Err(placeholder) => ThumbnailResult::Placeholder(placeholder),
    }
}

/// The still format of an embedded thumbnail, recognised by its magic bytes:
/// JPEG, PNG, or WebP, the formats WhatsApp clients embed.
pub fn inline_image_format(bytes: &[u8]) -> Option<image::ImageFormat> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(image::ImageFormat::Jpeg)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(image::ImageFormat::Png)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(image::ImageFormat::WebP)
    } else {
        None
    }
}

/// Whether an embedded message thumbnail is small enough, and in a format
/// worth keeping in the archive.
pub fn is_inline_thumbnail(bytes: &[u8]) -> bool {
    // Ingest only screens out other formats, so it accepts the bare two-byte
    // JPEG start of image. Decoding forces the format from the full
    // signature, and that is the real guard.
    bytes.len() <= MAX_INLINE_THUMBNAIL_BYTES
        && (bytes.starts_with(&[0xff, 0xd8]) || inline_image_format(bytes).is_some())
}

/// Decode a message's embedded thumbnail at its own size, refusing anything
/// but small JPEG, PNG, or WebP images.
pub fn decode_inline_thumbnail(bytes: &[u8]) -> ThumbnailResult {
    decode_inline(
        bytes,
        MAX_INLINE_THUMBNAIL_BYTES,
        MAX_INLINE_THUMBNAIL_DIMENSION,
        MAX_INLINE_THUMBNAIL_PIXELS,
    )
}

/// Decode a saved profile picture at its own size under the same rules as
/// embedded thumbnails, with larger bounds; the file comes from WhatsApp's
/// servers.
pub fn decode_avatar_file(path: &std::path::Path) -> ThumbnailResult {
    use std::io::Read;

    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| {
        file.take(MAX_AVATAR_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
    });
    if read.is_err() {
        return ThumbnailResult::Placeholder(ThumbnailPlaceholder::DecodeFailed);
    }
    decode_inline(
        &bytes,
        MAX_AVATAR_FILE_BYTES,
        MAX_AVATAR_DIMENSION,
        MAX_AVATAR_PIXELS,
    )
}

fn decode_inline(
    bytes: &[u8],
    max_bytes: usize,
    max_dimension: u32,
    max_pixels: u64,
) -> ThumbnailResult {
    if bytes.len() > max_bytes {
        return ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge);
    }
    let Some(format) = inline_image_format(bytes) else {
        return ThumbnailResult::Placeholder(ThumbnailPlaceholder::DecodeFailed);
    };
    match decode_bounded(bytes, format, max_dimension, max_pixels) {
        Ok(decoded) => rgba_result(decoded.into_rgba8()),
        Err(placeholder) => ThumbnailResult::Placeholder(placeholder),
    }
}

/// Reads the header first so a huge image is refused before the decoder
/// allocates pixels for it. The header read gets the same limits: a PNG
/// inflates its iCCP profile while reading the header.
fn decode_bounded(
    bytes: &[u8],
    format: image::ImageFormat,
    max_dimension: u32,
    max_pixels: u64,
) -> Result<image::DynamicImage, ThumbnailPlaceholder> {
    let reader = || {
        let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
        reader.limits(limits(max_dimension, max_pixels));
        reader
    };
    let (width, height) = reader().into_dimensions().map_err(placeholder_for)?;
    let pixels = u64::from(width).checked_mul(u64::from(height));
    if width == 0
        || height == 0
        || width > max_dimension
        || height > max_dimension
        || pixels.is_none_or(|pixels| pixels > max_pixels)
    {
        return Err(ThumbnailPlaceholder::TooLarge);
    }
    reader().decode().map_err(placeholder_for)
}

fn placeholder_for(error: image::ImageError) -> ThumbnailPlaceholder {
    match error {
        image::ImageError::Limits(_) => ThumbnailPlaceholder::TooLarge,
        _ => ThumbnailPlaceholder::DecodeFailed,
    }
}

fn rgba_result(image: image::RgbaImage) -> ThumbnailResult {
    ThumbnailResult::Image(DecodedThumbnail {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

/// Explicit renderer-safe content data. Debug output redacts user-authored content.
#[derive(Clone, Eq, PartialEq)]
pub enum NativeMediaContent {
    Document {
        file_name: String,
        detail: String,
    },
    Contact {
        display_name: String,
    },
    Location {
        label: String,
    },
    Poll {
        question: String,
        options: Vec<PollOptionPresentation>,
        quiz: bool,
    },
    /// Quick-reply labels under the message text.
    Buttons {
        text: String,
        footer: Option<String>,
        labels: Vec<String>,
        /// Index of the button already answered.
        answered: Option<usize>,
    },
    /// List heading with the button label and its sections.
    List {
        title: String,
        description: Option<String>,
        button: String,
        footer: Option<String>,
        sections: Vec<ListSectionPresentation>,
        /// Title of the row already chosen.
        answered: Option<String>,
    },
    /// Business template: body text and (label, address) buttons.
    Template {
        text: String,
        footer: Option<String>,
        links: Vec<(String, String)>,
    },
    /// A call event: the symbolic icon and its text.
    Call {
        icon: &'static str,
        text: String,
    },
    /// A line that reports something that happened in the chat, such as a pin.
    System {
        icon: &'static str,
        text: String,
    },
    VideoPlaceholder,
    UnsupportedPlaceholder,
    Other,
}

impl fmt::Debug for NativeMediaContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Document { .. } => "Document",
            Self::Contact { .. } => "Contact",
            Self::Location { .. } => "Location",
            Self::Poll { .. } => "Poll",
            Self::Buttons { .. } => "Buttons",
            Self::List { .. } => "List",
            Self::Template { .. } => "Template",
            Self::Call { .. } => "Call",
            Self::System { .. } => "System",
            Self::VideoPlaceholder => "VideoPlaceholder",
            Self::UnsupportedPlaceholder => "UnsupportedPlaceholder",
            Self::Other => "Other",
        };
        formatter.write_str(name)
    }
}

/// One list section: optional heading and its rows as (title, detail).
#[derive(Clone, Eq, PartialEq)]
pub struct ListSectionPresentation {
    pub title: Option<String>,
    pub rows: Vec<(String, Option<String>)>,
}

#[derive(Clone, Eq, PartialEq)]
pub struct PollOptionPresentation {
    pub text: String,
    pub votes: usize,
    pub selected: bool,
    pub correct: bool,
}

impl fmt::Debug for PollOptionPresentation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PollOptionPresentation")
            .field("votes", &self.votes)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct ReplyPresentation {
    pub sender: Option<String>,
    pub summary: String,
}

impl fmt::Debug for ReplyPresentation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ReplyPresentation(..)")
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct ReactionPresentation {
    pub emoji: String,
    pub count: usize,
    pub selected: bool,
}

impl fmt::Debug for ReactionPresentation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReactionPresentation")
            .field("count", &self.count)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct NativeMessageContent {
    pub content: NativeMediaContent,
    pub reply: Option<ReplyPresentation>,
    pub forwarded: bool,
    pub reactions: Vec<ReactionPresentation>,
}

impl fmt::Debug for NativeMessageContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NativeMessageContent")
            .field("content", &self.content)
            .field("has_reply", &self.reply.is_some())
            .field("forwarded", &self.forwarded)
            .field("reaction_count", &self.reactions.len())
            .finish()
    }
}

/// Build display content without exposing protocol identifiers, vCards, coordinates, or paths.
pub fn project_content(message: &Message) -> NativeMessageContent {
    let content = match &message.content {
        Content::Document {
            media,
            file_name,
            pages,
            ..
        } => {
            let mut detail = vec![crate::util::bytes(media.size)];
            if let Some(pages) = pages {
                detail.push(format!("{pages} pages"));
            }
            NativeMediaContent::Document {
                file_name: safe_file_name(file_name),
                detail: detail.join(" · "),
            }
        }
        Content::Contact { display_name, .. } => NativeMediaContent::Contact {
            display_name: display_name.clone(),
        },
        Content::Location { name, address, .. } => NativeMediaContent::Location {
            label: name
                .as_deref()
                .or(address.as_deref())
                .unwrap_or("Location")
                .to_owned(),
        },
        Content::Poll {
            question,
            options,
            state,
        } => NativeMediaContent::Poll {
            question: question.clone(),
            quiz: state.quiz,
            options: options
                .iter()
                .enumerate()
                .map(|(index, text)| PollOptionPresentation {
                    text: text.clone(),
                    votes: state.counts.get(index).copied().unwrap_or(0),
                    selected: state.selected.contains(&index),
                    correct: state.correct == Some(index) && !state.selected.is_empty(),
                })
                .collect(),
        },
        Content::Buttons {
            text,
            footer,
            buttons,
            answered,
        } => NativeMediaContent::Buttons {
            text: text.clone(),
            footer: footer.clone(),
            labels: buttons.iter().map(|button| button.label.clone()).collect(),
            answered: answered
                .as_ref()
                .and_then(|id| buttons.iter().position(|button| &button.id == id)),
        },
        Content::List {
            title,
            description,
            button,
            footer,
            sections,
            answered,
        } => NativeMediaContent::List {
            title: title.clone(),
            description: description.clone(),
            button: button.clone(),
            footer: footer.clone(),
            sections: sections
                .iter()
                .map(|section| ListSectionPresentation {
                    title: section.title.clone(),
                    rows: section
                        .rows
                        .iter()
                        .map(|row| (row.title.clone(), row.description.clone()))
                        .collect(),
                })
                .collect(),
            answered: answered
                .as_deref()
                .and_then(|id| message.content.choice(id))
                .map(|(title, _)| title.to_owned()),
        },
        Content::Template {
            text,
            footer,
            links,
        } => NativeMediaContent::Template {
            text: text.clone(),
            footer: footer.clone(),
            links: links
                .iter()
                .map(|link| (link.label.clone(), link.url.clone()))
                .collect(),
        },
        Content::Call {
            video,
            outgoing,
            outcome,
            seconds,
        } => NativeMediaContent::Call {
            icon: crate::model::call::call_icon(*outgoing, *outcome),
            text: crate::model::call::call_summary(*video, *outgoing, *outcome, *seconds),
        },
        Content::System { event } => NativeMediaContent::System {
            icon: event.icon(),
            text: event.line(message.from_me, message.sender_name.as_deref()),
        },
        Content::Video { .. } => NativeMediaContent::VideoPlaceholder,
        Content::Unsupported { .. } => NativeMediaContent::UnsupportedPlaceholder,
        _ => NativeMediaContent::Other,
    };

    let reply = message.quoted.as_ref().map(|quoted| ReplyPresentation {
        sender: quoted.sender_name.clone(),
        summary: quoted.summary.clone(),
    });
    NativeMessageContent {
        content,
        reply,
        forwarded: message.forwarded,
        reactions: project_reactions(&message.reactions),
    }
}

fn project_reactions(reactions: &[crate::model::Reaction]) -> Vec<ReactionPresentation> {
    let mut projected: Vec<ReactionPresentation> = Vec::new();
    for reaction in reactions {
        let amount = usize::try_from(reaction.count.unwrap_or(1)).unwrap_or(usize::MAX);
        if amount == 0 {
            continue;
        }
        if let Some(existing) = projected
            .iter_mut()
            .find(|entry| entry.emoji == reaction.emoji)
        {
            existing.count = existing.count.saturating_add(amount);
            existing.selected |= reaction.from_me;
        } else {
            projected.push(ReactionPresentation {
                emoji: reaction.emoji.clone(),
                count: amount,
                selected: reaction.from_me,
            });
        }
    }
    projected
}

/// Keeps document labels to a filename component, even for Windows-style paths.
pub(crate) fn safe_file_name(file_name: &str) -> String {
    let name = file_name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    if name.trim().is_empty() || name == "." || name == ".." {
        "Document".to_owned()
    } else {
        name
    }
}

/// Typed activation result for a downloadable or already-local attachment.
#[derive(Clone, Eq, PartialEq)]
pub enum NativeMediaAction {
    CopyContactPhone(String),
    OpenContact(crate::contact_cards::ContactCard),
    MessageContact {
        id: String,
        name: String,
    },
    Open(PathBuf),
    /// Copy the file to a place the user picks.
    Save(PathBuf),
    ViewPhotos {
        chat: String,
        messages: Vec<String>,
        start: usize,
    },
    ViewVideo {
        chat: String,
        message: String,
    },
    Download {
        chat: String,
        message: String,
    },
    /// Toggles the nested sound of a sticker with audio. Downloading and
    /// playback both go through here so the floating mute button has one
    /// entry point.
    ToggleStickerSound {
        chat: String,
        message: String,
    },
    VoteQuiz {
        chat: String,
        message: String,
        choice: usize,
    },
    /// Submit or withdraw an ordinary poll vote using explicit option indices.
    VotePoll {
        chat: String,
        message: String,
        choices: Vec<usize>,
    },
    /// Reply to an interactive message with one of its quick-reply buttons.
    AnswerButton {
        chat: String,
        message: String,
        button: String,
    },
    /// Reply to a list message with one of its rows.
    AnswerListRow {
        chat: String,
        message: String,
        row: String,
    },
}

impl fmt::Debug for NativeMediaAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CopyContactPhone(_) => formatter.write_str("CopyContactPhone(..)"),
            Self::OpenContact(_) => formatter.write_str("OpenContact(..)"),
            Self::MessageContact { .. } => formatter.write_str("MessageContact { .. }"),
            Self::Open(_) => formatter.write_str("Open(..)"),
            Self::Save(_) => formatter.write_str("Save(..)"),
            Self::ViewPhotos { .. } => formatter.write_str("ViewPhotos { .. }"),
            Self::ViewVideo { .. } => formatter.write_str("ViewVideo { .. }"),
            Self::Download { .. } => formatter.write_str("Download { .. }"),
            Self::ToggleStickerSound { .. } => formatter.write_str("ToggleStickerSound { .. }"),
            Self::VoteQuiz { .. } => formatter.write_str("VoteQuiz { .. }"),
            Self::VotePoll { .. } => formatter.write_str("VotePoll { .. }"),
            Self::AnswerButton { .. } => formatter.write_str("AnswerButton { .. }"),
            Self::AnswerListRow { .. } => formatter.write_str("AnswerListRow { .. }"),
        }
    }
}

/// Resolve attachment activation without putting paths or identifiers in presentation data.
pub fn attachment_action(message: &Message) -> Option<NativeMediaAction> {
    let media = message.content.media()?;
    // A file removed from the cache downloads again.
    if let Some(path) = media.path.as_ref().filter(|path| path.is_file()) {
        return Some(NativeMediaAction::Open(path.clone()));
    }
    match &media.state {
        MediaState::Downloading => None,
        MediaState::Idle | MediaState::Failed(_) => Some(NativeMediaAction::Download {
            chat: message.chat.clone(),
            message: message.id.clone(),
        }),
    }
}

/// Shared generation source for cancelling stale asynchronous decodes.
#[derive(Clone, Default)]
pub struct DecodeToken(Arc<AtomicU64>, Vec<DecodeToken>);

impl DecodeToken {
    /// Makes `cancel` on this token cancel `child` too. A token serves one
    /// decode at a time, so a widget with several images needs one per image.
    pub fn adopt(&mut self, child: DecodeToken) {
        self.1.push(child);
    }

    /// Start new decode generation; all earlier tickets become stale.
    pub fn issue(&self) -> DecodeTicket {
        let generation = self.0.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        DecodeTicket {
            source: self.0.clone(),
            generation,
        }
    }

    /// Invalidates outstanding decode tickets when virtualized row is recycled.
    pub fn cancel(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
        self.1.iter().for_each(DecodeToken::cancel);
    }
}

#[derive(Clone)]
pub struct DecodeTicket {
    source: Arc<AtomicU64>,
    generation: u64,
}

impl DecodeTicket {
    /// True while no newer decode has superseded this ticket.
    pub fn is_current(&self) -> bool {
        self.source.load(Ordering::Acquire) == self.generation
    }

    /// Decode only for the current generation, discarding completion if superseded mid-decode.
    pub fn decode_thumbnail(&self, bytes: &[u8]) -> Option<ThumbnailResult> {
        if !self.is_current() {
            return None;
        }
        let result = decode_thumbnail(bytes);
        self.is_current().then_some(result)
    }
}

pub(crate) fn image_limits() -> image::Limits {
    limits(MAX_THUMBNAIL_DIMENSION, MAX_THUMBNAIL_PIXELS)
}

fn limits(max_dimension: u32, max_pixels: u64) -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_dimension);
    limits.max_image_height = Some(max_dimension);
    limits.max_alloc = Some(max_pixels.saturating_mul(4));
    limits
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;

    use super::*;
    use crate::model::{Delivery, Media, MediaState, Quoted, Reaction};

    fn media() -> Media {
        Media {
            mime: "application/octet-stream".into(),
            size: 2_048,
            width: Some(640),
            height: Some(480),
            path: Some(PathBuf::from("/private/user/photo.jpg")),
            state: MediaState::Idle,
            view_once: false,
        }
    }

    fn message(content: Content) -> Message {
        Message {
            id: "private-message-id".into(),
            chat: "private-chat-id".into(),
            sender: "private-sender".into(),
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

    #[test]
    fn thumbnail_decode_is_bounded_and_rejects_oversized_inputs() {
        let image = image::RgbaImage::from_pixel(1_024, 128, image::Rgba([1, 2, 3, 255]));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let ThumbnailResult::Image(thumbnail) = decode_thumbnail(encoded.get_ref()) else {
            panic!("expected decoded thumbnail");
        };
        assert!(thumbnail.width <= MAX_THUMBNAIL_EDGE);
        assert!(thumbnail.height <= MAX_THUMBNAIL_EDGE);
        assert_eq!(
            thumbnail.rgba.len(),
            (thumbnail.width * thumbnail.height * 4) as usize
        );

        let too_wide = image::RgbaImage::from_pixel(
            MAX_THUMBNAIL_DIMENSION + 1,
            1,
            image::Rgba([1, 2, 3, 255]),
        );
        let mut encoded_too_wide = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(too_wide)
            .write_to(&mut encoded_too_wide, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(
            decode_thumbnail(encoded_too_wide.get_ref()),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge)
        );

        let oversized = vec![0; MAX_THUMBNAIL_INPUT_BYTES + 1];
        assert_eq!(
            decode_thumbnail(&oversized),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge)
        );
    }

    fn encoded(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([9, 80, 160, 255]));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .to_rgb8()
            .write_to(&mut encoded, format)
            .unwrap();
        encoded.into_inner()
    }

    #[test]
    fn inline_thumbnails_decode_at_their_own_size() {
        for format in [
            image::ImageFormat::Jpeg,
            image::ImageFormat::Png,
            image::ImageFormat::WebP,
        ] {
            let ThumbnailResult::Image(thumbnail) =
                decode_inline_thumbnail(&encoded(72, 40, format))
            else {
                panic!("expected decoded {format:?} thumbnail");
            };
            assert_eq!((thumbnail.width, thumbnail.height), (72, 40));
            assert_eq!(thumbnail.rgba.len(), 72 * 40 * 4);
        }
    }

    #[test]
    fn hostile_inline_thumbnails_give_placeholders() {
        let tiff = b"II*\0\x08\0\0\0\x01\0\0\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0".to_vec();
        let garbage: Vec<u8> = (0..4_096_u32)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let mut fake_jpeg = vec![0xff, 0xd8, 0xff, 0xe0];
        fake_jpeg.extend_from_slice(&garbage);
        let mut bare_start_of_image = vec![0xff, 0xd8];
        bare_start_of_image.extend_from_slice(&garbage);
        let gif = encoded(4, 4, image::ImageFormat::Gif);
        for bytes in [
            tiff,
            garbage,
            fake_jpeg,
            bare_start_of_image,
            gif,
            Vec::new(),
        ] {
            assert_eq!(
                decode_inline_thumbnail(&bytes),
                ThumbnailResult::Placeholder(ThumbnailPlaceholder::DecodeFailed)
            );
            assert_eq!(
                decode_thumbnail(&bytes),
                ThumbnailResult::Placeholder(ThumbnailPlaceholder::DecodeFailed)
            );
        }

        let wide = encoded(60_000, 1, image::ImageFormat::Png);
        assert!(wide.len() <= MAX_INLINE_THUMBNAIL_BYTES);
        assert_eq!(
            decode_inline_thumbnail(&wide),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge)
        );
        let over_thumbnail_edge = encoded(
            MAX_INLINE_THUMBNAIL_DIMENSION + 1,
            1,
            image::ImageFormat::Png,
        );
        assert_eq!(
            decode_inline_thumbnail(&over_thumbnail_edge),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge)
        );
        let header_only = &wide[..8 + 8 + 13 + 4];
        assert!(matches!(
            decode_inline_thumbnail(header_only),
            ThumbnailResult::Placeholder(_)
        ));

        let mut oversized = encoded(8, 8, image::ImageFormat::Jpeg);
        oversized.resize(MAX_INLINE_THUMBNAIL_BYTES + 1, 0);
        assert!(!is_inline_thumbnail(&oversized));
        assert_eq!(
            decode_inline_thumbnail(&oversized),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge)
        );
    }

    #[test]
    fn avatar_files_decode_under_inline_bounds() {
        let directory = tempfile::tempdir().unwrap();
        let avatar = directory.path().join("avatar.jpg");
        std::fs::write(&avatar, encoded(96, 96, image::ImageFormat::Jpeg)).unwrap();
        assert!(matches!(
            decode_avatar_file(&avatar),
            ThumbnailResult::Image(DecodedThumbnail {
                width: 96,
                height: 96,
                ..
            })
        ));

        let huge = directory.path().join("huge.png");
        std::fs::write(
            &huge,
            encoded(MAX_AVATAR_DIMENSION + 1, 2, image::ImageFormat::Png),
        )
        .unwrap();
        assert_eq!(
            decode_avatar_file(&huge),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::TooLarge)
        );
        let tiff = directory.path().join("avatar.tiff");
        std::fs::write(&tiff, b"MM\0*\0\0\0\x08").unwrap();
        assert_eq!(
            decode_avatar_file(&tiff),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::DecodeFailed)
        );
        assert_eq!(
            decode_avatar_file(&directory.path().join("missing.jpg")),
            ThumbnailResult::Placeholder(ThumbnailPlaceholder::DecodeFailed)
        );
    }

    #[test]
    fn rich_content_carries_renderable_data_but_debug_redacts_private_payloads() {
        let mut message = message(Content::Poll {
            question: "Private poll question".into(),
            options: vec!["Private option".into(), "Publicly rendered option".into()],
            state: crate::model::PollState {
                counts: vec![4],
                selected: vec![1],
                ..Default::default()
            },
        });
        message.quoted = Some(Quoted {
            id: "secret-id".into(),
            sender: "secret-address".into(),
            sender_name: Some("Private sender".into()),
            summary: "Private reply text".into(),
            mentions: Vec::new(),
        });
        message.forwarded = true;
        message.reactions = vec![
            Reaction {
                sender: "private-reactor-a".into(),
                from_me: false,
                emoji: "🔥".into(),
                count: None,
            },
            Reaction {
                sender: "private-reactor-b".into(),
                from_me: true,
                emoji: "🔥".into(),
                count: None,
            },
        ];

        let projected = project_content(&message);
        let NativeMediaContent::Poll {
            question, options, ..
        } = &projected.content
        else {
            panic!("expected poll presentation");
        };
        assert_eq!(question, "Private poll question");
        assert_eq!(options[0].votes, 4);
        assert_eq!(options[1].votes, 0);
        assert!(options[1].selected);
        assert_eq!(
            projected.reply.as_ref().unwrap().summary,
            "Private reply text"
        );
        assert!(projected.forwarded);
        assert_eq!(projected.reactions[0].count, 2);
        assert!(projected.reactions[0].selected);

        let debug = format!("{projected:?}");
        for secret in [
            "Private poll question",
            "Private option",
            "Private sender",
            "Private reply text",
            "private-reactor-a",
            "secret-address",
        ] {
            assert!(!debug.contains(secret));
        }
    }

    #[test]
    fn document_contact_and_location_projection_omits_paths_vcard_and_coordinates() {
        let cases = [
            message(Content::Document {
                media: media(),
                file_name: r"C:\Users\private\report.pdf".into(),
                caption: None,
                pages: Some(2),
            }),
            message(Content::Contact {
                display_name: "Private contact".into(),
                vcard: "BEGIN:VCARD;TEL:+15555550123".into(),
            }),
            message(Content::Location {
                latitude: 12.345,
                longitude: -67.89,
                name: Some("Private place".into()),
                address: Some("Private street".into()),
            }),
        ];
        let projected: Vec<_> = cases.iter().map(project_content).collect();
        assert!(
            matches!(&projected[0].content, NativeMediaContent::Document { file_name, .. } if file_name == "report.pdf")
        );
        assert!(
            matches!(&projected[1].content, NativeMediaContent::Contact { display_name } if display_name == "Private contact")
        );
        assert!(
            matches!(&projected[2].content, NativeMediaContent::Location { label } if label == "Private place")
        );
        let debug = format!("{projected:?}");
        for secret in ["C:\\Users", "+15555550123", "12.345", "-67.89"] {
            assert!(!debug.contains(secret));
        }
    }

    #[test]
    fn actions_are_typed_and_decode_tickets_cancel_stale_work() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut pending = message(Content::Image {
            media: media(),
            caption: None,
        });
        if let Content::Image { media, .. } = &mut pending.content {
            media.path = Some(file.path().to_path_buf());
        }
        assert_eq!(
            attachment_action(&pending),
            Some(NativeMediaAction::Open(file.path().to_path_buf()))
        );

        let mut downloadable = message(Content::Image {
            media: media(),
            caption: None,
        });
        if let Content::Image { media, .. } = &mut downloadable.content {
            media.path = None;
        }
        assert_eq!(
            attachment_action(&downloadable),
            Some(NativeMediaAction::Download {
                chat: "private-chat-id".into(),
                message: "private-message-id".into(),
            })
        );
        if let Content::Image { media, .. } = &mut downloadable.content {
            media.state = MediaState::Downloading;
        }
        assert_eq!(attachment_action(&downloadable), None);

        let mut album = DecodeToken::default();
        let tile = DecodeToken::default();
        album.adopt(tile.clone());
        let ticket = tile.issue();
        assert!(ticket.is_current());
        album.cancel();
        assert!(!ticket.is_current());

        let token = DecodeToken::default();
        let first = token.issue();
        assert!(first.is_current());
        let second = token.issue();
        assert!(!first.is_current());
        assert_eq!(first.decode_thumbnail(&[]), None);
        assert!(second.is_current());
        assert_eq!(
            second.decode_thumbnail(&[]),
            Some(ThumbnailResult::Placeholder(
                ThumbnailPlaceholder::DecodeFailed
            ))
        );
    }

    #[test]
    fn action_debug_omits_paths_and_protocol_identifiers() {
        let actions = [
            NativeMediaAction::Open(PathBuf::from("/private/user/photo.jpg")),
            NativeMediaAction::Save(PathBuf::from("/private/user/photo.jpg")),
            NativeMediaAction::Download {
                chat: "private-chat-id".into(),
                message: "private-message-id".into(),
            },
            NativeMediaAction::ToggleStickerSound {
                chat: "private-chat-id".into(),
                message: "private-message-id".into(),
            },
            NativeMediaAction::AnswerButton {
                chat: "private-chat-id".into(),
                message: "private-message-id".into(),
                button: "private-button-id".into(),
            },
            NativeMediaAction::AnswerListRow {
                chat: "private-chat-id".into(),
                message: "private-message-id".into(),
                row: "private-row-id".into(),
            },
        ];

        let debug = format!("{actions:?}");
        assert!(debug.contains("Open(..)"));
        assert!(debug.contains("Save(..)"));
        assert!(debug.contains("Download { .. }"));
        assert!(debug.contains("ToggleStickerSound { .. }"));
        assert!(debug.contains("AnswerButton { .. }"));
        assert!(!debug.contains("private-button-id"));
        assert!(debug.contains("AnswerListRow { .. }"));
        assert!(!debug.contains("private-row-id"));
        for secret in [
            "/private/user/photo.jpg",
            "private-chat-id",
            "private-message-id",
        ] {
            assert!(!debug.contains(secret));
        }
    }

    #[test]
    fn call_events_project_to_an_icon_and_their_summary() {
        let projected = project_content(&message(Content::Call {
            video: false,
            outgoing: false,
            outcome: crate::model::CallOutcome::Missed,
            seconds: None,
        }));
        assert!(matches!(
            &projected.content,
            NativeMediaContent::Call { icon: "call-missed-symbolic", text } if text == "Missed voice call"
        ));
        let projected = project_content(&message(Content::Call {
            video: true,
            outgoing: true,
            outcome: crate::model::CallOutcome::Completed,
            seconds: Some(138),
        }));
        assert!(matches!(
            &projected.content,
            NativeMediaContent::Call { icon: "call-outgoing-symbolic", text } if text == "Video call ended · 02:18"
        ));
    }
}
