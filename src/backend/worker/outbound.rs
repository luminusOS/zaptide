//! Outbound attachment preparation, upload, and cache persistence.

use super::*;

pub(super) const THUMBNAIL_SIDE: u32 = 96;

pub(super) struct FileSendRequest {
    pub(super) paths: Vec<PathBuf>,
    pub(super) documents: HashSet<PathBuf>,
    pub(super) caption: Option<String>,
    pub(super) quoting: Option<String>,
    pub(super) mentions: Vec<String>,
    pub(super) hd: bool,
}

pub(super) struct PastedImageRequest {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Vec<u8>,
    pub(super) caption: Option<String>,
    pub(super) quoting: Option<String>,
    pub(super) mentions: Vec<String>,
}

struct Prepared {
    message: wa::Message,
    content: Content,
    thumbnail: Option<Vec<u8>>,
    data: PreparedData,
    mime: String,
    file_name: Option<String>,
    audio: Option<PreparedAudio>,
}

struct PreparedAudio {
    bytes: Vec<u8>,
    mime: String,
    seconds: Option<u32>,
}

enum PreparedData {
    Bytes(Vec<u8>),
    Snapshot(tempfile::NamedTempFile),
}

struct FileUploadSource {
    file: tempfile::NamedTempFile,
    len: u64,
    progress: Option<Progress>,
}

/// Receives how much of a send is done, from 0 to 1.
type Progress = std::sync::Arc<dyn Fn(f64) + Send + Sync>;

/// Maps one step of a send onto its share of the whole.
fn progress_step(progress: &Progress, from: f64, to: f64) -> Progress {
    let progress = progress.clone();
    std::sync::Arc::new(move |done| progress(from + (to - from) * done))
}

struct CountingReader {
    inner: std::fs::File,
    read: u64,
    len: u64,
    progress: Progress,
}

impl std::io::Read for CountingReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = std::io::Read::read(&mut self.inner, buffer)?;
        self.read += count as u64;
        (self.progress)(self.read as f64 / self.len.max(1) as f64);
        Ok(count)
    }
}

fn upload_staging_file(directory: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".upload-")
        .suffix(".tmp")
        .rand_bytes(32)
        .tempfile_in(directory)
}

impl whatsapp_rust::wacore::upload::UploadSource for FileUploadSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn reader_from(&self, offset: u64) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        use std::io::Seek;
        let mut file = std::fs::File::open(self.file.path())?;
        file.seek(std::io::SeekFrom::Start(offset))?;
        Ok(match &self.progress {
            Some(progress) => Box::new(CountingReader {
                inner: file,
                read: offset,
                len: self.len,
                progress: progress.clone(),
            }),
            None => Box::new(file),
        })
    }
}

async fn encrypt_snapshot(
    snapshot: &tempfile::NamedTempFile,
    media_type: MediaType,
) -> Result<
    (
        FileUploadSource,
        whatsapp_rust::wacore::upload::EncryptedMediaInfo,
    ),
    String,
> {
    let input = std::fs::File::open(snapshot.path()).map_err(|error| error.to_string())?;
    let directory = snapshot
        .path()
        .parent()
        .ok_or("Missing staging directory")?;
    let output = upload_staging_file(directory).map_err(|error| error.to_string())?;
    tokio::task::spawn_blocking(move || {
        let mut output = output;
        let info = whatsapp_rust::wacore::upload::encrypt_media_streaming(
            input,
            output.as_file_mut(),
            media_type,
        )
        .map_err(|error| error.to_string())?;
        let len = output
            .as_file()
            .metadata()
            .map_err(|error| error.to_string())?
            .len();
        let source = FileUploadSource {
            file: output,
            len,
            progress: None,
        };
        Ok((source, info))
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn snapshot_session_file(
    source: &Path,
    directory: &Path,
    generation: u64,
    current_generation: &AtomicU64,
    cache_lock: &tokio::sync::Mutex<()>,
) -> Result<tempfile::NamedTempFile, String> {
    let staging = {
        let _guard = cache_lock.lock().await;
        if current_generation.load(Ordering::Acquire) != generation {
            return Err(ACCOUNT_CHANGED.to_owned());
        }
        tokio::fs::create_dir_all(directory)
            .await
            .map_err(|error| error.to_string())?;
        if current_generation.load(Ordering::Acquire) != generation {
            return Err(ACCOUNT_CHANGED.to_owned());
        }
        upload_staging_file(directory).map_err(|error| error.to_string())?
    };
    let source = source.to_owned();
    let staging = tokio::task::spawn_blocking(move || {
        let mut input = std::fs::File::open(source)?;
        let mut staging = staging;
        std::io::copy(&mut input, staging.as_file_mut())?;
        Ok::<_, std::io::Error>(staging)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let _guard = cache_lock.lock().await;
    if current_generation.load(Ordering::Acquire) != generation {
        return Err(ACCOUNT_CHANGED.to_owned());
    }
    Ok(staging)
}

async fn promote_session_snapshot(
    staging: tempfile::NamedTempFile,
    destination: &Path,
    generation: u64,
    current_generation: &AtomicU64,
    cache_lock: &tokio::sync::Mutex<()>,
) -> Result<PathBuf, String> {
    let _guard = cache_lock.lock().await;
    if current_generation.load(Ordering::Acquire) != generation {
        return Err(ACCOUNT_CHANGED.to_owned());
    }
    promote_download(staging.path(), destination, None).map_err(|error| error.to_string())
}

struct FileOutboundContext<'a> {
    client: &'a Client,
    chat: &'a str,
    me: &'a str,
    dir: &'a Path,
    session_generation: u64,
    session_generation_shared: &'a AtomicU64,
    session_cache_lock: &'a tokio::sync::Mutex<()>,
}

struct FileOutboundRequest {
    /// Id of a pending row already shown for this send, if any.
    id: Option<String>,
    prepared: Prepared,
    caption: Option<String>,
    mentions: Vec<String>,
    context: Option<wa::ContextInfo>,
    quoted: Option<Quoted>,
}

pub(super) fn encode_jpeg(image: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
    encoder
        .encode_image(&image.to_rgb8())
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Longest side of a photo sent in standard quality.
const PHOTO_MAX_SIDE: u32 = 1600;
/// Longest side of a photo sent in HD.
const PHOTO_HD_MAX_SIDE: u32 = 2560;

/// Decodes a photo upright and no larger than `max_side`. Re-encoding the
/// result drops the file's metadata, including any camera location.
fn standard_photo<R: std::io::BufRead + std::io::Seek>(
    reader: image::ImageReader<R>,
    max_side: u32,
) -> Result<image::DynamicImage, String> {
    use image::ImageDecoder;
    let mut decoder = reader
        .with_guessed_format()
        .map_err(|error| error.to_string())?
        .into_decoder()
        .map_err(|error| error.to_string())?;
    let orientation = decoder.orientation().map_err(|error| error.to_string())?;
    let mut decoded =
        image::DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    decoded.apply_orientation(orientation);
    if decoded.width().max(decoded.height()) > max_side {
        decoded = decoded.resize(max_side, max_side, image::imageops::FilterType::Lanczos3);
    }
    Ok(decoded)
}

/// Builds the pre-download attachment thumbnail.
pub(super) fn thumbnail_jpeg(image: &image::DynamicImage) -> Option<Vec<u8>> {
    let small = image.thumbnail(THUMBNAIL_SIDE, THUMBNAIL_SIDE);
    encode_jpeg(&small, 60).ok()
}

/// Uploads a recording and builds a push-to-talk message with waveform.
async fn prepare_voice(
    client: &Client,
    bytes: Vec<u8>,
    seconds: u32,
    waveform: Vec<u8>,
    context: Option<Box<wa::ContextInfo>>,
) -> Result<Prepared, String> {
    let mime = "audio/ogg; codecs=opus".to_owned();
    let size = bytes.len() as u64;
    let upload = client
        .upload(bytes.clone(), MediaType::Audio, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let message = audio_message(
        upload,
        from_default!(AudioOptions {
            mimetype: Some(mime.clone()),
            duration_seconds: Some(seconds),
            ptt: Some(true),
            waveform: Some(waveform.clone()),
            context_info: context,
        }),
    );
    Ok(Prepared {
        message,
        content: Content::Audio {
            media: media(Some(&mime), Some(size), None, None),
            seconds: Some(seconds),
            voice_note: true,
            waveform,
        },
        thumbnail: None,
        data: PreparedData::Bytes(bytes),
        mime,
        file_name: None,
        audio: None,
    })
}

/// Uploads a file and builds its message. Images are encoded as JPEG.
async fn prepare_media(
    client: &Client,
    bytes: Vec<u8>,
    mime: &str,
    file_name: Option<&str>,
    gif: bool,
) -> Result<Prepared, String> {
    let kind = mime.split('/').next().unwrap_or_default();
    let is_picture = crate::media_metadata::is_photo(mime);
    if is_picture {
        let (jpeg, width, height, thumbnail) = tokio::task::spawn_blocking(move || {
            let reader = image::ImageReader::new(std::io::Cursor::new(bytes));
            let decoded = standard_photo(reader, PHOTO_MAX_SIDE)?;
            Ok::<_, String>((
                encode_jpeg(&decoded, 88)?,
                decoded.width(),
                decoded.height(),
                thumbnail_jpeg(&decoded),
            ))
        })
        .await
        .map_err(|error| error.to_string())??;
        let upload = client
            .upload(jpeg.clone(), MediaType::Image, UploadOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        let mut message = image_message(
            upload,
            from_default!(ImageOptions {
                caption: None,
                mimetype: Some("image/jpeg".to_owned()),
                jpeg_thumbnail: thumbnail.clone(),
                context_info: None,
            }),
        );
        if let Some(image) = message.image_message.as_option_mut() {
            image.width = Some(width);
            image.height = Some(height);
        }
        return Ok(Prepared {
            message,
            content: Content::Image {
                caption: None,
                media: media(
                    Some(&"image/jpeg".to_owned()),
                    Some(jpeg.len() as u64),
                    Some(width),
                    Some(height),
                ),
            },
            thumbnail,
            data: PreparedData::Bytes(jpeg),
            mime: "image/jpeg".to_owned(),
            file_name: None,
            audio: None,
        });
    }
    let size = bytes.len() as u64;
    let mime_owned = mime.to_owned();
    if kind == "video" {
        let upload = client
            .upload(bytes.clone(), MediaType::Video, UploadOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        let message = video_message(
            upload,
            from_default!(VideoOptions {
                mimetype: Some(mime_owned.clone()),
                gif_playback: Some(gif),
            }),
        );
        return Ok(Prepared {
            message,
            content: Content::Video {
                caption: None,
                media: media(Some(&mime_owned), Some(size), None, None),
                seconds: None,
                gif,
            },
            thumbnail: None,
            data: PreparedData::Bytes(bytes),
            mime: mime_owned,
            file_name: file_name.map(str::to_owned),
            audio: None,
        });
    }
    if kind == "audio" {
        let upload = client
            .upload(bytes.clone(), MediaType::Audio, UploadOptions::default())
            .await
            .map_err(|error| error.to_string())?;
        let message = audio_message(
            upload,
            from_default!(AudioOptions {
                mimetype: Some(mime_owned.clone()),
                ptt: Some(false),
            }),
        );
        return Ok(Prepared {
            message,
            content: Content::Audio {
                media: media(Some(&mime_owned), Some(size), None, None),
                seconds: None,
                voice_note: false,
                waveform: Vec::new(),
            },
            thumbnail: None,
            data: PreparedData::Bytes(bytes),
            mime: mime_owned,
            file_name: file_name.map(str::to_owned),
            audio: None,
        });
    }
    prepare_document(client, bytes, mime, file_name).await
}

/// Uploads any file as a document, keeping its name and original bytes.
async fn prepare_document(
    client: &Client,
    bytes: Vec<u8>,
    mime: &str,
    file_name: Option<&str>,
) -> Result<Prepared, String> {
    let size = bytes.len() as u64;
    let mime_owned = mime.to_owned();
    let upload = client
        .upload(bytes.clone(), MediaType::Document, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let name = file_name.unwrap_or("file").to_owned();
    let message = document_message(
        upload,
        from_default!(DocumentOptions {
            mimetype: Some(mime_owned.clone()),
            file_name: Some(name.clone()),
            title: Some(name.clone()),
        }),
    );
    Ok(Prepared {
        message,
        content: Content::Document {
            media: media(Some(&mime_owned), Some(size), None, None),
            file_name: name.clone(),
            caption: None,
            pages: None,
        },
        thumbnail: None,
        data: PreparedData::Bytes(bytes),
        mime: mime_owned,
        file_name: Some(name),
        audio: None,
    })
}

async fn prepare_streamed_file(
    client: &Client,
    snapshot: tempfile::NamedTempFile,
    mime: &str,
    file_name: Option<&str>,
    document: bool,
    progress: Progress,
) -> Result<Prepared, String> {
    let kind = mime.split('/').next().unwrap_or_default();
    let media_type = if document {
        MediaType::Document
    } else {
        match kind {
            "video" => MediaType::Video,
            "audio" => MediaType::Audio,
            _ => MediaType::Document,
        }
    };
    let snapshot = if matches!(media_type, MediaType::Video | MediaType::Audio) {
        scrub_snapshot(snapshot).await?
    } else {
        snapshot
    };
    let (mut source, info) = encrypt_snapshot(&snapshot, media_type).await?;
    source.progress = Some(progress);
    let size = info.file_length;
    let upload = client
        .upload_stream(source, info, media_type)
        .await
        .map_err(|error| error.to_string())?;
    let mime = mime.to_owned();
    let (message, content, file_name) = match media_type {
        MediaType::Video => (
            video_message(
                upload,
                from_default!(VideoOptions {
                    mimetype: Some(mime.clone()),
                    gif_playback: Some(false),
                }),
            ),
            Content::Video {
                caption: None,
                media: media(Some(&mime), Some(size), None, None),
                seconds: None,
                gif: false,
            },
            file_name.map(str::to_owned),
        ),
        MediaType::Audio => (
            audio_message(
                upload,
                from_default!(AudioOptions {
                    mimetype: Some(mime.clone()),
                    ptt: Some(false),
                }),
            ),
            Content::Audio {
                media: media(Some(&mime), Some(size), None, None),
                seconds: None,
                voice_note: false,
                waveform: Vec::new(),
            },
            file_name.map(str::to_owned),
        ),
        _ => {
            let name = file_name.unwrap_or("file").to_owned();
            (
                document_message(
                    upload,
                    from_default!(DocumentOptions {
                        mimetype: Some(mime.clone()),
                        file_name: Some(name.clone()),
                        title: Some(name.clone()),
                    }),
                ),
                Content::Document {
                    media: media(Some(&mime), Some(size), None, None),
                    file_name: name.clone(),
                    caption: None,
                    pages: None,
                },
                Some(name),
            )
        }
    };
    Ok(Prepared {
        message,
        content,
        thumbnail: None,
        data: PreparedData::Snapshot(snapshot),
        mime,
        file_name,
        audio: None,
    })
}

/// Removes personal metadata from our own copy of a video or audio file.
async fn scrub_snapshot(
    snapshot: tempfile::NamedTempFile,
) -> Result<tempfile::NamedTempFile, String> {
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(snapshot.path())
            .map_err(|error| error.to_string())?;
        let length =
            crate::media_metadata::scrub(&mut file).map_err(crate::media_metadata::failure)?;
        file.set_len(length).map_err(|error| error.to_string())?;
        Ok(snapshot)
    })
    .await
    .map_err(|error| error.to_string())?
}

const CONVERT_FAILED: &str = "the video could not be converted";

struct ChatVideo {
    snapshot: tempfile::NamedTempFile,
    mime: String,
    /// Known only for converted files, whose picture is stored upright.
    size: Option<(u32, u32)>,
    seconds: Option<u32>,
}

/// Converts a chat video unless every client already plays it and it is no
/// larger than the chosen quality.
async fn prepare_chat_video(
    snapshot: tempfile::NamedTempFile,
    name: PathBuf,
    mime: String,
    hd: bool,
    progress: Progress,
) -> Result<ChatVideo, String> {
    use crate::video_transcode::{Cut, Quality};
    tokio::task::spawn_blocking(move || {
        let quality = if hd { Quality::HD } else { Quality::STANDARD };
        let duration = crate::video_probe::duration_seconds(snapshot.path());
        let seconds = duration.map(|duration| duration.ceil() as u32);
        if crate::video_transcode::fits_chat(snapshot.path(), &name, quality) {
            progress(1.0);
            return Ok(ChatVideo {
                snapshot,
                mime,
                size: None,
                seconds,
            });
        }
        let directory = snapshot
            .path()
            .parent()
            .ok_or("Missing staging directory")?;
        let output = upload_staging_file(directory).map_err(|error| error.to_string())?;
        let cut = Cut {
            start: 0.0,
            end: duration.map_or(86_400.0, |duration| duration + 1.0),
            mute: false,
            quality,
        };
        crate::video_transcode::transcode(
            snapshot.path(),
            output.path(),
            cut,
            &std::sync::atomic::AtomicBool::new(false),
            |done| progress(done),
        )
        .map_err(|_| CONVERT_FAILED.to_owned())?;
        let size = crate::video_transcode::picture_size(output.path());
        Ok(ChatVideo {
            snapshot: output,
            mime: "video/mp4".to_owned(),
            size,
            seconds,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Longest side of the video preview kept for our own chat.
const POSTER_SIDE: u32 = 480;

/// A sent video's first picture, for the bubble here and on the other side.
struct Poster {
    /// Sent inside the message.
    wire: Option<Vec<u8>>,
    /// Kept in the archive; larger so the bubble stays sharp.
    local: Option<Vec<u8>>,
    size: (u32, u32),
}

async fn video_poster(path: PathBuf) -> Option<Poster> {
    tokio::task::spawn_blocking(move || {
        let picture = image::DynamicImage::ImageRgba8(crate::video_probe::poster(&path)?);
        Some(Poster {
            wire: thumbnail_jpeg(&picture),
            local: encode_jpeg(&picture.thumbnail(POSTER_SIDE, POSTER_SIDE), 70).ok(),
            size: (picture.width(), picture.height()),
        })
    })
    .await
    .ok()
    .flatten()
}

/// The row shown while a file is still being prepared and uploaded.
fn upload_preview(
    id: String,
    chat: &str,
    me: &str,
    path: &Path,
    document: bool,
    caption: Option<String>,
    quoted: Option<Quoted>,
) -> Message {
    let mime = attachment_mime(path);
    let size = std::fs::metadata(path).map_or(0, |metadata| metadata.len());
    let mut file = media(Some(&mime), Some(size), None, None);
    file.path = Some(path.to_path_buf());
    let kind = mime.split('/').next().unwrap_or_default();
    let content = match kind {
        "image" if !document && mime != "image/gif" => Content::Image {
            caption,
            media: file,
        },
        "video" if !document => Content::Video {
            caption,
            media: file,
            seconds: None,
            gif: false,
        },
        "audio" if !document => Content::Audio {
            media: file,
            seconds: None,
            voice_note: false,
            waveform: Vec::new(),
        },
        _ => Content::Document {
            media: file,
            file_name: path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            caption,
            pages: None,
        },
    };
    Message {
        id,
        chat: chat.to_owned(),
        sender: me.to_owned(),
        sender_name: None,
        from_me: true,
        timestamp: crate::util::now(),
        content,
        status: Delivery::Pending,
        delivered_at: None,
        read_at: None,
        quoted,
        reactions: Vec::new(),
        edited: false,
        mentions: Vec::new(),
        forwarded: false,
        thumbnail: None,
    }
}

struct PreparedPhoto {
    snapshot: tempfile::NamedTempFile,
    width: u32,
    height: u32,
    thumbnail: Option<Vec<u8>>,
}

async fn transform_photo_snapshot(
    snapshot: tempfile::NamedTempFile,
    max_side: u32,
) -> Result<PreparedPhoto, String> {
    tokio::task::spawn_blocking(move || {
        let input = std::fs::File::open(snapshot.path()).map_err(|error| error.to_string())?;
        let reader = image::ImageReader::new(std::io::BufReader::new(input));
        let decoded = standard_photo(reader, max_side)?;
        let (width, height) = (decoded.width(), decoded.height());
        let thumbnail = thumbnail_jpeg(&decoded);
        let directory = snapshot
            .path()
            .parent()
            .ok_or("Missing staging directory")?;
        let mut output = upload_staging_file(directory).map_err(|error| error.to_string())?;
        image::codecs::jpeg::JpegEncoder::new_with_quality(output.as_file_mut(), 88)
            .encode_image(&decoded.to_rgb8())
            .map_err(|error| error.to_string())?;
        Ok(PreparedPhoto {
            snapshot: output,
            width,
            height,
            thumbnail,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn prepare_streamed_photo(
    client: &Client,
    snapshot: tempfile::NamedTempFile,
    max_side: u32,
    progress: Progress,
) -> Result<Prepared, String> {
    let photo = transform_photo_snapshot(snapshot, max_side).await?;
    let (mut source, info) = encrypt_snapshot(&photo.snapshot, MediaType::Image).await?;
    source.progress = Some(progress);
    let size = info.file_length;
    let upload = client
        .upload_stream(source, info, MediaType::Image)
        .await
        .map_err(|error| error.to_string())?;
    let mut message = image_message(
        upload,
        from_default!(ImageOptions {
            caption: None,
            mimetype: Some("image/jpeg".to_owned()),
            jpeg_thumbnail: photo.thumbnail.clone(),
            context_info: None,
        }),
    );
    if let Some(image) = message.image_message.as_option_mut() {
        image.width = Some(photo.width);
        image.height = Some(photo.height);
    }
    Ok(Prepared {
        message,
        content: Content::Image {
            caption: None,
            media: media(
                Some(&"image/jpeg".to_owned()),
                Some(size),
                Some(photo.width),
                Some(photo.height),
            ),
        },
        thumbnail: photo.thumbnail,
        data: PreparedData::Snapshot(photo.snapshot),
        mime: "image/jpeg".to_owned(),
        file_name: None,
        audio: None,
    })
}

/// Uploads a WebP sticker and builds its message without a library builder.
async fn prepare_sticker(client: &Client, bytes: Vec<u8>) -> Result<Prepared, String> {
    let (animated, width, height) = tokio::task::spawn_blocking({
        let bytes = bytes.clone();
        move || {
            let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&bytes))
                .map_err(|error| error.to_string())?;
            let animated = decoder.has_animation();
            let (width, height) = image::ImageDecoder::dimensions(&decoder);
            Ok::<_, String>((animated, width, height))
        }
    })
    .await
    .map_err(|error| error.to_string())??;
    let upload = client
        .upload(bytes.clone(), MediaType::Sticker, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let message = from_default!(wa::Message {
        sticker_message: MessageField::some(from_default!(wa::message::StickerMessage {
            url: Some(upload.url),
            direct_path: Some(upload.direct_path),
            media_key: Some(upload.media_key.to_vec()),
            file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
            file_sha256: Some(upload.file_sha256.to_vec()),
            file_length: Some(upload.file_length),
            mimetype: Some("image/webp".to_owned()),
            media_key_timestamp: Some(upload.media_key_timestamp),
            is_animated: Some(animated),
            width: Some(width),
            height: Some(height),
        })),
    });
    Ok(Prepared {
        message,
        content: Content::Sticker {
            media: media(
                Some(&"image/webp".to_owned()),
                Some(bytes.len() as u64),
                Some(width),
                Some(height),
            ),
            animated,
            audio: None,
        },
        thumbnail: None,
        data: PreparedData::Bytes(bytes),
        mime: "image/webp".to_owned(),
        file_name: None,
        audio: None,
    })
}

/// Uploads a WebP sticker plus its nested sound and builds the message with
/// the `audioMessage` field set, so saved stickers keep their sound.
async fn prepare_sticker_with_audio(
    client: &Client,
    bytes: Vec<u8>,
    audio_bytes: Vec<u8>,
    audio_mime: String,
    audio_seconds: Option<u32>,
) -> Result<Prepared, String> {
    let (animated, width, height) = tokio::task::spawn_blocking({
        let bytes = bytes.clone();
        move || {
            let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&bytes))
                .map_err(|error| error.to_string())?;
            let animated = decoder.has_animation();
            let (width, height) = image::ImageDecoder::dimensions(&decoder);
            Ok::<_, String>((animated, width, height))
        }
    })
    .await
    .map_err(|error| error.to_string())??;
    let upload = client
        .upload(bytes.clone(), MediaType::Sticker, UploadOptions::default())
        .await
        .map_err(|error| error.to_string())?;
    let audio_upload = client
        .upload(
            audio_bytes.clone(),
            MediaType::Audio,
            UploadOptions::default(),
        )
        .await
        .map_err(|error| error.to_string())?;
    let audio_msg = audio_message(
        audio_upload,
        from_default!(AudioOptions {
            mimetype: Some(audio_mime.clone()),
            duration_seconds: audio_seconds,
            ptt: Some(false),
        }),
    );
    let nested = audio_msg
        .audio_message
        .as_option()
        .cloned()
        .ok_or_else(|| "Audio upload did not produce a message".to_owned())?;
    let mut message = from_default!(wa::Message {
        sticker_message: MessageField::some(from_default!(wa::message::StickerMessage {
            url: Some(upload.url),
            direct_path: Some(upload.direct_path),
            media_key: Some(upload.media_key.to_vec()),
            file_enc_sha256: Some(upload.file_enc_sha256.to_vec()),
            file_sha256: Some(upload.file_sha256.to_vec()),
            file_length: Some(upload.file_length),
            mimetype: Some("image/webp".to_owned()),
            media_key_timestamp: Some(upload.media_key_timestamp),
            is_animated: Some(animated),
            width: Some(width),
            height: Some(height),
        })),
    });
    if let Some(sticker) = message.sticker_message.as_option_mut() {
        sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
            nested,
        )));
    }
    Ok(Prepared {
        message,
        content: Content::Sticker {
            media: media(
                Some(&"image/webp".to_owned()),
                Some(bytes.len() as u64),
                Some(width),
                Some(height),
            ),
            animated,
            audio: Some(crate::model::StickerSound {
                media: media(
                    Some(&audio_mime),
                    Some(audio_bytes.len() as u64),
                    None,
                    None,
                ),
                seconds: audio_seconds,
            }),
        },
        thumbnail: None,
        data: PreparedData::Bytes(bytes),
        mime: "image/webp".to_owned(),
        file_name: None,
        audio: Some(PreparedAudio {
            bytes: audio_bytes,
            mime: audio_mime,
            seconds: audio_seconds,
        }),
    })
}

/// Copies a sent attachment to media storage and builds its archive row.
async fn file_outbound(
    context: FileOutboundContext<'_>,
    request: FileOutboundRequest,
) -> Result<(Message, Vec<u8>), String> {
    let FileOutboundContext {
        client,
        chat,
        me,
        dir,
        session_generation,
        session_generation_shared,
        session_cache_lock,
    } = context;
    let FileOutboundRequest {
        id,
        mut prepared,
        caption,
        mentions,
        mut context,
        quoted,
    } = request;
    if let Some(caption) = caption.filter(|caption| !caption.trim().is_empty()) {
        match &mut prepared.content {
            Content::Image { caption: slot, .. }
            | Content::Video { caption: slot, .. }
            | Content::Document { caption: slot, .. } => *slot = Some(caption.clone()),
            _ => {}
        }
        if let Some(image) = prepared.message.image_message.as_option_mut() {
            image.caption = Some(caption.clone());
        }
        if let Some(video) = prepared.message.video_message.as_option_mut() {
            video.caption = Some(caption.clone());
        }
        if let Some(document) = prepared.message.document_message.as_option_mut() {
            document.caption = Some(caption);
        }
    }
    if !mentions.is_empty() {
        context.get_or_insert_default().mentioned_jid = mentions.clone();
    }
    if let Some(context) = context {
        prepared.message.set_context_info(context);
    }
    let id = id.unwrap_or_else(|| client.generate_message_id().into_string());
    let path = media_path(
        dir,
        chat,
        &id,
        &prepared.mime,
        prepared.file_name.as_deref(),
    );
    if session_generation_shared.load(Ordering::Acquire) != session_generation {
        return Err("The linked account changed while preparing the attachment".to_owned());
    }
    let path = match prepared.data {
        PreparedData::Bytes(bytes) => {
            write_session_cache_file(
                dir,
                &path,
                &bytes,
                session_generation,
                session_generation_shared,
                None,
                session_cache_lock,
            )
            .await?
        }
        PreparedData::Snapshot(staging) => {
            promote_session_snapshot(
                staging,
                &path,
                session_generation,
                session_generation_shared,
                session_cache_lock,
            )
            .await?
        }
    };
    let mut content = prepared.content;
    if let Some(media) = content.media_mut() {
        media.path = Some(path);
    }
    // Persist a sticker sound next to its picture so playback and resends
    // keep working. The image keeps its own destination by mime.
    if let (Some(audio), Some(sound)) = (prepared.audio, content.sticker_audio_mut()) {
        let audio_path = media_path(dir, chat, &id, &audio.mime, None);
        write_session_cache_file(
            dir,
            &audio_path,
            &audio.bytes,
            session_generation,
            session_generation_shared,
            None,
            session_cache_lock,
        )
        .await?;
        sound.media.path = Some(audio_path);
        sound.media.size = audio.bytes.len() as u64;
        sound.media.mime = audio.mime;
        sound.seconds = audio.seconds;
    }
    let row = Message {
        id,
        chat: chat.to_owned(),
        sender: me.to_owned(),
        sender_name: None,
        from_me: true,
        timestamp: crate::util::now(),
        content,
        status: Delivery::Pending,
        delivered_at: None,
        read_at: None,
        quoted,
        reactions: Vec::new(),
        edited: false,
        mentions: mentions
            .into_iter()
            .filter_map(|id| {
                let user = id.split('@').next()?.to_owned();
                (!user.is_empty()).then_some(MentionRef {
                    user,
                    id,
                    name: None,
                })
            })
            .collect(),
        forwarded: false,
        thumbnail: prepared.thumbnail,
    };
    Ok((row, prepared.message.encode_to_vec()))
}

pub(super) fn consume_attachment_reply(
    success: bool,
    caption: &mut Option<String>,
    context: &mut Option<wa::ContextInfo>,
    quoted: &mut Option<Quoted>,
    mentions: &mut Vec<String>,
) {
    if success {
        *caption = None;
        *context = None;
        *quoted = None;
        mentions.clear();
    }
}

fn sanitize(id: &str) -> String {
    id.chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

/// Keep the cache name well under the 255-byte file name limit once the
/// parts, the extension and a collision number are joined.
const MAX_NAME_CHARS: usize = 120;
const MAX_ID_CHARS: usize = 64;

pub(super) fn media_path(
    dir: &Path,
    chat: &str,
    id: &str,
    mime: &str,
    file_name: Option<&str>,
) -> PathBuf {
    let extension = extension_for(mime, file_name);
    let capped = |text: &str, limit: usize| {
        let mut text = sanitize(text);
        text.truncate(limit);
        text
    };
    let id = capped(id, MAX_ID_CHARS);
    let stem = match file_name.and_then(|name| Path::new(name).file_stem()?.to_str()) {
        Some(name) => format!("{id}-{}-{}", chat_tag(chat), capped(name, MAX_NAME_CHARS)),
        None => format!("{}-{id}", capped(chat, MAX_ID_CHARS)),
    };
    dir.join(format!("{stem}.{extension}"))
}

/// Message ids are only unique per sender, so named documents carry a short
/// digest of their chat to keep two chats from sharing a cache file.
fn chat_tag(chat: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(chat.as_bytes())[..4])
}

const PROMOTION_ATTEMPTS: usize = 100;

/// Moves a finished download to `destination`. `recorded` is the path the
/// archive already holds for this message: when it is `destination` or one
/// of its numbered siblings, the file is this message's own and is replaced
/// (as when two downloads of it overlap). Otherwise no existing file is
/// replaced and a numbered name next to `destination` is used. Returns the
/// path the download now lives at.
pub(super) fn promote_download(
    staged: &Path,
    destination: &Path,
    recorded: Option<&Path>,
) -> std::io::Result<PathBuf> {
    if let Some(own) = recorded.filter(|path| is_destination_or_sibling(path, destination)) {
        std::fs::rename(staged, own)?;
        return Ok(own.to_owned());
    }
    for attempt in 0..PROMOTION_ATTEMPTS {
        let candidate = match attempt {
            0 => destination.to_owned(),
            n => numbered_path(destination, n),
        };
        match rename_no_replace(staged, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

fn numbered_path(path: &Path, n: usize) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    let name = match path.extension() {
        Some(extension) => format!("{stem}-{n}.{}", extension.to_string_lossy()),
        None => format!("{stem}-{n}"),
    };
    path.with_file_name(name)
}

fn is_destination_or_sibling(path: &Path, destination: &Path) -> bool {
    if path == destination {
        return true;
    }
    if path.parent() != destination.parent() || path.extension() != destination.extension() {
        return false;
    }
    let (Some(stem), Some(own)) = (
        destination.file_stem().and_then(|stem| stem.to_str()),
        path.file_stem().and_then(|stem| stem.to_str()),
    ) else {
        return false;
    };
    own.strip_prefix(stem)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit()))
}

fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // Some filesystems (NFS, older FUSE) reject the flag; a hard link
        // gives the same no-replace guarantee there.
        Err(Errno::INVAL | Errno::NOSYS) => match std::fs::hard_link(from, to) {
            Ok(()) => {
                if std::fs::remove_file(from).is_err() {
                    log::debug!("could not remove a staged download after linking it");
                }
                Ok(())
            }
            Err(error)
                if matches!(
                    Errno::from_io_error(&error),
                    Some(Errno::PERM | Errno::NOTSUP | Errno::NOSYS)
                ) =>
            {
                rename_if_absent(from, to)
            }
            Err(error) => Err(error),
        },
        Err(errno) => Err(errno.into()),
    }
}

/// Last resort where the filesystem has neither the rename flag nor hard
/// links (FAT, some FUSE mounts): not atomic, but it still never replaces
/// a file that is already there when the check runs.
fn rename_if_absent(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(to) {
        Ok(_) => Err(std::io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::fs::rename(from, to),
        Err(error) => Err(error),
    }
}

pub(super) fn attachment_mime(path: &Path) -> String {
    let is_rpm = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rpm"));
    if is_rpm {
        // mime_guess lists RealAudio's plugin type first for .rpm, which would
        // route a package through the audio message path.
        return "application/x-rpm".to_owned();
    }
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string()
}

/// Keep staging names short and independent for overlapping downloads, even
/// when both attempts fetch the same message payload. Stay in the destination
/// directory so promotion can use an atomic rename.
pub(super) fn download_staging_path(dir: &Path) -> Result<PathBuf, getrandom::Error> {
    download_staging_path_with(dir, |bytes| getrandom::fill(bytes))
}

fn download_staging_path_with<E>(
    dir: &Path,
    fill: impl FnOnce(&mut [u8; 16]) -> Result<(), E>,
) -> Result<PathBuf, E> {
    let mut bytes = [0; 16];
    fill(&mut bytes)?;
    Ok(dir.join(format!(".download-{}.tmp", hex::encode(bytes))))
}

/// Staging files untouched for this long belong to a download that was
/// interrupted, never to one still streaming in another instance.
const STALE_STAGING_AGE: Duration = Duration::from_secs(60 * 60);

/// Whether `name` is exactly what [`download_staging_path`] produces.
fn is_staging_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(".download-"))
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|token| {
            token.len() == 32
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

fn is_upload_staging_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(".upload-"))
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|token| token.len() == 32 && token.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Removes staging files that interrupted transfers left directly in `dir`:
/// regular files only (a symlink is never followed or removed), named
/// exactly like a staging file, last modified at least `max_age` before
/// `now`. Returns how many were removed.
pub(super) fn remove_stale_staging_files(
    dir: &Path,
    max_age: Duration,
    now: std::time::SystemTime,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            is_staging_name(&entry.file_name()) || is_upload_staging_name(&entry.file_name())
        })
        // DirEntry::file_type and DirEntry::metadata describe the entry
        // itself and do not traverse symlinks.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| {
            entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| now.duration_since(modified).is_ok_and(|age| age >= max_age))
        })
        .filter(|entry| std::fs::remove_file(entry.path()).is_ok())
        .count()
}

/// Why a streamed download produced no staging file.
#[derive(Debug)]
pub(super) enum StagedDownload<E> {
    /// The download itself failed, verification included.
    Fetch(E),
    /// The cache could not take the file, or the account changed.
    Local(String),
}

const ACCOUNT_CHANGED: &str = "The linked account changed during the download";

/// Streams a download into a new staging file at `path`. `fetch` receives
/// the open file and returns it once the media is complete and verified; on
/// any failure the staging file is removed. The cache lock is held only
/// while the file is created and while the result is checked, not while the
/// body streams, so a logout does not wait for a large download; a cleanup
/// that runs meanwhile bumps the generation and the file is discarded.
pub(super) async fn stream_session_cache_file<E, F, Fut>(
    directory: &Path,
    path: &Path,
    generation: u64,
    current_generation: &AtomicU64,
    cache_lock: &tokio::sync::Mutex<()>,
    fetch: F,
) -> Result<PathBuf, StagedDownload<E>>
where
    F: FnOnce(std::fs::File) -> Fut,
    Fut: std::future::Future<Output = Result<std::fs::File, E>>,
{
    let active = || current_generation.load(Ordering::Acquire) == generation;
    let local = |error: std::io::Error| StagedDownload::Local(error.to_string());
    let file = {
        let _guard = cache_lock.lock().await;
        if !active() {
            return Err(StagedDownload::Local(ACCOUNT_CHANGED.to_owned()));
        }
        tokio::fs::create_dir_all(directory).await.map_err(local)?;
        if !active() {
            return Err(StagedDownload::Local(ACCOUNT_CHANGED.to_owned()));
        }
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(local)?;
        (RemoveOnDrop(Some(path)), file)
    };
    let (staging, file) = file;
    let fetched = fetch(file).await;
    let _guard = cache_lock.lock().await;
    match fetched {
        Ok(file) => {
            drop(file);
            if active() {
                staging.disarm();
                Ok(path.to_owned())
            } else {
                drop(staging);
                Err(StagedDownload::Local(ACCOUNT_CHANGED.to_owned()))
            }
        }
        Err(error) => {
            drop(staging);
            Err(StagedDownload::Fetch(error))
        }
    }
}

/// Removes a staging file unless the download it holds was kept, so a task
/// dropped mid-download (a runtime shutting down) leaves no partial file.
struct RemoveOnDrop<'a>(Option<&'a Path>);

impl RemoveOnDrop<'_> {
    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for RemoveOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Worker {
    /// Clears staging files left by transfers that a crash or a quit cut
    /// short, off the async threads.
    pub(super) fn remove_stale_staging(&self) {
        let dir = self.effective_media_dir();
        tokio::task::spawn_blocking(move || {
            let removed =
                remove_stale_staging_files(&dir, STALE_STAGING_AGE, std::time::SystemTime::now());
            if removed > 0 {
                log::info!("removed {removed} interrupted transfer staging files");
            }
        });
    }

    pub(super) fn send_files(&mut self, chat: ChatId, request: FileSendRequest) {
        let FileSendRequest {
            paths,
            documents,
            caption,
            quoting,
            mentions,
            hd,
        } = request;
        if paths.is_empty() {
            return;
        }
        let batch = self.next_attachment_batch;
        self.next_attachment_batch = self.next_attachment_batch.wrapping_add(1);
        let total = paths.len();
        let Some(client) = self.client.clone() else {
            for (index, path) in paths.into_iter().enumerate() {
                self.emit(Event::AttachmentCompleted {
                    chat: chat.clone(),
                    batch,
                    index,
                    total,
                    path,
                    success: false,
                });
            }
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let session_cache_lock = self.session_cache_lock.clone();
        let dir = self.effective_media_dir();
        let me = self.me();
        let (context, quoted) = self.quote_context(&chat, quoting.as_deref());
        tokio::spawn(async move {
            let mut caption = caption;
            let mut context = context;
            let mut quoted = quoted;
            let mut mentions = mentions;
            for (index, path) in paths.into_iter().enumerate() {
                let id = client.generate_message_id().into_string();
                let poster =
                    if attachment_mime(&path).starts_with("video/") && !documents.contains(&path) {
                        video_poster(path.clone()).await
                    } else {
                        None
                    };
                let mut preview = upload_preview(
                    id.clone(),
                    &chat,
                    &me,
                    &path,
                    documents.contains(&path),
                    caption.clone(),
                    quoted.clone(),
                );
                if let Some(poster) = &poster {
                    preview.thumbnail = poster.local.clone();
                    if let Content::Video { media, .. } = &mut preview.content {
                        media.width = Some(poster.size.0);
                        media.height = Some(poster.size.1);
                    }
                }
                let _ = Completion {
                    generation: session_generation,
                    done: Done::UploadStarted {
                        row: Box::new(preview),
                    },
                }
                .send(&commands);
                let progress: Progress = {
                    let commands = commands.clone();
                    let (chat, id) = (chat.clone(), id.clone());
                    let reported = std::sync::atomic::AtomicU8::new(0);
                    std::sync::Arc::new(move |done: f64| {
                        let percent = (done.clamp(0.0, 1.0) * 100.0) as u8;
                        if reported.fetch_max(percent, Ordering::AcqRel) < percent {
                            let _ = Completion {
                                generation: session_generation,
                                done: Done::UploadProgress {
                                    chat: chat.clone(),
                                    id: id.clone(),
                                    percent,
                                },
                            }
                            .send(&commands);
                        }
                    })
                };
                let outcome = async {
                    let mime = attachment_mime(&path);
                    let file_name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    let document = documents.contains(&path);
                    let picture = crate::media_metadata::is_photo(&mime);
                    // A photo that cannot be re-encoded would keep its
                    // metadata, so it only goes out as a document.
                    if !document && !picture && mime.starts_with("image/") && mime != "image/gif" {
                        return Err(crate::media_metadata::REFUSED.to_owned());
                    }
                    let snapshot = snapshot_session_file(
                        &path,
                        &dir,
                        session_generation,
                        &session_generation_shared,
                        &session_cache_lock,
                    )
                    .await?;
                    let prepared = if picture && !document {
                        let side = if hd {
                            PHOTO_HD_MAX_SIDE
                        } else {
                            PHOTO_MAX_SIDE
                        };
                        prepare_streamed_photo(&client, snapshot, side, progress.clone()).await?
                    } else if mime.starts_with("video/") && !document {
                        // Converting, when needed, is the first half.
                        let video = prepare_chat_video(
                            snapshot,
                            path.clone(),
                            mime,
                            hd,
                            progress_step(&progress, 0.0, 0.5),
                        )
                        .await?;
                        let name = path
                            .with_extension(super::extension_for(&video.mime, None))
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned());
                        let mut prepared = prepare_streamed_file(
                            &client,
                            video.snapshot,
                            &video.mime,
                            name.as_deref(),
                            false,
                            progress_step(&progress, 0.5, 1.0),
                        )
                        .await?;
                        // An unconverted file keeps the size of the original.
                        let size = video.size.or(poster.as_ref().map(|poster| poster.size));
                        if let Some(message) = prepared.message.video_message.as_option_mut() {
                            message.seconds = video.seconds;
                            message.width = size.map(|size| size.0);
                            message.height = size.map(|size| size.1);
                            message.jpeg_thumbnail =
                                poster.as_ref().and_then(|poster| poster.wire.clone());
                        }
                        if let Content::Video { media, seconds, .. } = &mut prepared.content {
                            media.width = size.map(|size| size.0);
                            media.height = size.map(|size| size.1);
                            *seconds = video.seconds;
                        }
                        prepared.thumbnail =
                            poster.as_ref().and_then(|poster| poster.local.clone());
                        prepared
                    } else {
                        prepare_streamed_file(
                            &client,
                            snapshot,
                            &mime,
                            file_name.as_deref(),
                            document,
                            progress.clone(),
                        )
                        .await?
                    };
                    file_outbound(
                        FileOutboundContext {
                            client: &client,
                            chat: &chat,
                            me: &me,
                            dir: &dir,
                            session_generation,
                            session_generation_shared: &session_generation_shared,
                            session_cache_lock: &session_cache_lock,
                        },
                        FileOutboundRequest {
                            id: Some(id.clone()),
                            prepared,
                            caption: caption.clone(),
                            mentions: mentions.clone(),
                            context: context.clone(),
                            quoted: quoted.clone(),
                        },
                    )
                    .await
                }
                .await;
                match outcome {
                    Ok((row, raw)) => {
                        let (sent_tx, mut sent_rx) = tokio::sync::mpsc::unbounded_channel();
                        let queued = Completion {
                            generation: session_generation,
                            done: Done::OutboundBatch {
                                chat: chat.clone(),

                                row: Box::new(row),
                                raw,
                                sent: sent_tx,
                            },
                        }
                        .send(&commands)
                        .is_ok();
                        // Queued after the row, which replaces the preview.
                        let _ = Completion {
                            generation: session_generation,
                            done: Done::UploadEnded {
                                chat: chat.clone(),
                                id,
                            },
                        }
                        .send(&commands);
                        let success = queued && sent_rx.recv().await.unwrap_or(false);
                        consume_attachment_reply(
                            success,
                            &mut caption,
                            &mut context,
                            &mut quoted,
                            &mut mentions,
                        );
                        let _ = Completion {
                            generation: session_generation,
                            done: Done::AttachmentCompleted {
                                chat: chat.clone(),

                                batch,
                                index,
                                total,
                                path,
                                success,
                            },
                        }
                        .send(&commands);
                    }
                    Err(error) => {
                        let _ = Completion {
                            generation: session_generation,
                            done: Done::UploadEnded {
                                chat: chat.clone(),
                                id,
                            },
                        }
                        .send(&commands);
                        let converting = error == CONVERT_FAILED;
                        if converting || error == crate::media_metadata::REFUSED {
                            let _ = Completion {
                                generation: session_generation,
                                done: Done::AttachmentRefused { converting },
                            }
                            .send(&commands);
                        }
                        let _ = Completion {
                            generation: session_generation,
                            done: Done::AttachmentCompleted {
                                chat: chat.clone(),

                                batch,
                                index,
                                total,
                                path,
                                success: false,
                            },
                        }
                        .send(&commands);
                    }
                }
            }
        });
    }

    pub(super) fn send_pasted_image(&mut self, chat: ChatId, request: PastedImageRequest) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let session_cache_lock = self.session_cache_lock.clone();
        let dir = self.effective_media_dir();
        let me = self.me();
        let (context, quoted) = self.quote_context(&chat, request.quoting.as_deref());
        tokio::spawn(async move {
            let outcome = async {
                let encoded = tokio::task::spawn_blocking(move || {
                    let image =
                        image::RgbaImage::from_raw(request.width, request.height, request.rgba)
                            .ok_or_else(|| "Clipboard image data is invalid".to_owned())?;
                    encode_jpeg(&image::DynamicImage::ImageRgba8(image), 88)
                })
                .await
                .map_err(|error| error.to_string())??;
                let prepared = prepare_media(&client, encoded, "image/jpeg", None, false).await?;
                file_outbound(
                    FileOutboundContext {
                        client: &client,
                        chat: &chat,
                        me: &me,
                        dir: &dir,
                        session_generation,
                        session_generation_shared: &session_generation_shared,
                        session_cache_lock: &session_cache_lock,
                    },
                    FileOutboundRequest {
                        id: None,
                        prepared,
                        caption: request.caption,
                        mentions: request.mentions,
                        context,
                        quoted,
                    },
                )
                .await
            }
            .await;
            match outcome {
                Ok((row, raw)) => {
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::Outbound {
                            chat,

                            row: Box::new(row),
                            raw,
                        },
                    }
                    .send(&commands);
                }
                Err(error) => {
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::Sent {
                            chat,
                            id: String::new(),

                            error: Some(format!("Could not send the picture: {error}")),
                        },
                    }
                    .send(&commands);
                }
            }
        });
    }

    /// Encodes and sends an OGG/Opus voice message with optional quote.
    pub(super) fn send_voice(&mut self, chat: ChatId, samples: Vec<f32>, quoting: Option<String>) {
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let (context, shown) = self.quote_context(&chat, quoting.as_deref());
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let session_cache_lock = self.session_cache_lock.clone();
        let dir = self.effective_media_dir();
        let me = self.me();
        tokio::spawn(async move {
            let outcome = async {
                let (bytes, seconds, waveform) = tokio::task::spawn_blocking(move || {
                    let mut samples = samples;
                    crate::voice::normalize(&mut samples);
                    let seconds = (samples.len() as f64 / f64::from(crate::voice::RATE))
                        .round()
                        .max(1.0) as u32;
                    let waveform = crate::voice::waveform(&samples);
                    crate::voice::encode(&samples).map(|bytes| (bytes, seconds, waveform))
                })
                .await
                .map_err(|error| error.to_string())??;
                let prepared =
                    prepare_voice(&client, bytes, seconds, waveform, context.map(Box::new)).await?;
                file_outbound(
                    FileOutboundContext {
                        client: &client,
                        chat: &chat,
                        me: &me,
                        dir: &dir,
                        session_generation,
                        session_generation_shared: &session_generation_shared,
                        session_cache_lock: &session_cache_lock,
                    },
                    FileOutboundRequest {
                        id: None,
                        prepared,
                        caption: None,
                        mentions: Vec::new(),
                        context: None,
                        quoted: shown,
                    },
                )
                .await
            }
            .await;
            match outcome {
                Ok((row, raw)) => {
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::Outbound {
                            chat,

                            row: Box::new(row),
                            raw,
                        },
                    }
                    .send(&commands);
                }
                Err(error) => {
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::Sent {
                            chat,
                            id: String::new(),

                            error: Some(format!("Could not send the voice message: {error}")),
                        },
                    }
                    .send(&commands);
                }
            }
        });
    }

    pub(super) fn send_sticker(&mut self, chat: ChatId, path: PathBuf) {
        let (Some(client), Some(_)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let commands = self.commands.clone();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let session_cache_lock = self.session_cache_lock.clone();
        let dir = self.effective_media_dir();
        let me = self.me();
        let saved_audio: Option<(PathBuf, String, Option<u32>)> = self
            .archive
            .sticker_audio_for_image(&path)
            .ok()
            .flatten()
            .and_then(|sound| {
                sound
                    .media
                    .path
                    .clone()
                    .filter(|path| path.is_file())
                    .map(|path| (path, sound.media.mime.clone(), sound.seconds))
            })
            .or_else(|| {
                (path.parent() == Some(self.dirs.saved_sticker_dir().as_path()))
                    .then(|| super::stickers::sticker_audio_sidecar(&path))
                    .flatten()
                    .map(|(path, mime)| (path, mime, None))
            });
        // Show the sticker at once, as text sends do; the upload fills in
        // the same row, or marks it failed.
        let id = client.generate_message_id().into_string();
        let mut preview = media(Some(&"image/webp".to_owned()), None, None, None);
        preview.path = Some(path.clone());
        let preview_audio = saved_audio.as_ref().map(|(path, mime, seconds)| {
            let mut audio_media = media(Some(mime), None, None, None);
            audio_media.path = Some(path.clone());
            crate::model::StickerSound {
                media: audio_media,
                seconds: *seconds,
            }
        });
        self.store_message(
            Message {
                id: id.clone(),
                chat: chat.clone(),
                sender: me.clone(),
                sender_name: None,
                from_me: true,
                timestamp: crate::util::now(),
                content: Content::Sticker {
                    media: preview,
                    animated: false,
                    audio: preview_audio,
                },
                status: Delivery::Pending,
                delivered_at: None,
                read_at: None,
                quoted: None,
                reactions: Vec::new(),
                edited: false,
                mentions: Vec::new(),
                forwarded: false,
                thumbnail: None,
            },
            None,
            None,
        );
        tokio::spawn(async move {
            let outcome = async {
                let bytes = tokio::fs::read(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let prepared = match saved_audio {
                    Some((audio_path, audio_mime, audio_seconds)) => {
                        let audio_bytes = tokio::fs::read(&audio_path)
                            .await
                            .map_err(|error| error.to_string())?;
                        prepare_sticker_with_audio(
                            &client,
                            bytes,
                            audio_bytes,
                            audio_mime,
                            audio_seconds,
                        )
                        .await?
                    }
                    None => prepare_sticker(&client, bytes).await?,
                };
                file_outbound(
                    FileOutboundContext {
                        client: &client,
                        chat: &chat,
                        me: &me,
                        dir: &dir,
                        session_generation,
                        session_generation_shared: &session_generation_shared,
                        session_cache_lock: &session_cache_lock,
                    },
                    FileOutboundRequest {
                        id: Some(id.clone()),
                        prepared,
                        caption: None,
                        mentions: Vec::new(),
                        context: None,
                        quoted: None,
                    },
                )
                .await
            }
            .await;
            match outcome {
                Ok((row, raw)) => {
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::Outbound {
                            chat,

                            row: Box::new(row),
                            raw,
                        },
                    }
                    .send(&commands);
                }
                Err(error) => {
                    log::warn!("could not send the sticker: {error}");
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::Sent {
                            chat,
                            id,

                            error: Some(sanitized_send_error().to_owned()),
                        },
                    }
                    .send(&commands);
                }
            }
        });
    }
}

impl Worker {
    /// Save the same audience the protocol library uses to encrypt the send.
    pub(super) fn save_group_recipients(
        &self,
        chat: &str,
        id: &str,
        recipients: &[String],
    ) -> bool {
        let recipients: Vec<_> = recipients
            .iter()
            .map(|id| self.canonical_str(id))
            .filter(|id| !self.is_me(id))
            .collect();
        match self
            .archive
            .snapshot_group_recipients(chat, id, &recipients)
        {
            Ok(()) => true,
            Err(error) => {
                log::warn!("could not save the group message audience: {error}");
                false
            }
        }
    }

    pub(super) fn send_text(
        &mut self,
        chat: ChatId,
        text: String,
        quoting: Option<String>,
        mentions: Vec<String>,
        link_preview: Option<crate::model::LinkPreview>,
    ) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            self.emit(Event::Sent {
                chat,
                success: false,
            });
            return;
        };
        let (context, quoted_row) = self.quote_context(&chat, quoting.as_deref());
        let mut message = outgoing_text(text.clone(), context, &mentions);
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let mut link_preview =
            link_preview.filter(|preview| link_preview::matches_text(&text, preview));
        let thumbnail = link_preview
            .as_mut()
            .and_then(|preview| preview.thumbnail.take());
        if let Some(preview) = &link_preview {
            message = with_link_preview(
                message,
                &text,
                preview.clone(),
                thumbnail.clone(),
                expiration,
            );
        }
        let mentions = self.mentions_of(&mentions);
        let id = client.generate_message_id().into_string();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: link_preview.as_ref().map_or_else(
                || Content::text(text.clone()),
                |preview| Content::Text {
                    text: text.clone(),
                    preview: Some(preview.clone()),
                },
            ),
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: quoted_row,
            reactions: Vec::new(),
            edited: false,
            mentions,
            forwarded: false,
            thumbnail,
        };
        self.store_message_with_expiry(row, Some(message.encode_to_vec()), None, expiration);
        let session = OutgoingSession {
            client,
            commands: self.commands.clone(),
            generation: session_generation,
            generation_shared: session_generation_shared,
        };
        tokio::spawn(
            async move { send_outgoing(session, chat, jid, id, message, expiration).await },
        );
    }

    pub(super) fn set_link_previews(&self, enabled: bool) {
        if self.archive.set_meta(LOCAL_LINK_PREVIEWS, "1").is_err() {
            log::warn!("could not record the local link-preview override");
        }
        let Some(client) = self.client.clone() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        tokio::spawn(async move {
            if let Err(error) = client
                .app_state_settings()
                .set_link_previews_disabled(!enabled)
                .await
            {
                log::warn!("link-preview setting was not synced: {error}");
            }
        });
    }

    /// Answers a buttons or list message with one of its choices. The wire
    /// message is a `ButtonsResponseMessage` or `ListResponseMessage`; the
    /// local row and its archived body are a plain reply quoting the
    /// original, which is what the user sees.
    /// Builds protocol context and archive metadata for an available quoted message.
    pub(super) fn quote_context(
        &self,
        chat: &ChatId,
        quoting: Option<&str>,
    ) -> (Option<wa::ContextInfo>, Option<Quoted>) {
        let Some((context, row)) = quoting.and_then(|id| {
            let raw = self.archive.raw(chat, id).ok().flatten()?;
            let quoted = wa::Message::decode_from_slice(&raw).ok()?;
            let row = self.archive.message(chat, id).ok().flatten()?;
            let jid = Self::jid_of(chat)?;
            let sender = Self::jid_of(&row.sender).unwrap_or_else(|| jid.clone());
            let context = whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info(
                row.id.clone(),
                &sender,
                &jid,
                &jid,
                &quoted,
            );
            Some((context, row))
        }) else {
            return (None, None);
        };
        let quoted = Quoted {
            mentions: row.mentions.clone(),
            id: row.id,
            sender_name: if row.from_me {
                Some("You".to_owned())
            } else {
                row.sender_name
                    .clone()
                    .or_else(|| self.name_for(&row.sender))
            },
            sender: row.sender,
            summary: row.content.summary(),
        };
        (Some(context), Some(quoted))
    }

    pub(super) fn forward_message(
        &mut self,
        from_chat: ChatId,
        message_id: String,
        to_chat: ChatId,
    ) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&to_chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Ok(Some(source)) = self.archive.message(&from_chat, &message_id) else {
            self.emit(Event::Error(
                "This message is not stored on this computer".to_owned(),
            ));
            return;
        };
        if matches!(
            source.content,
            Content::Revoked
                | Content::System { .. }
                | Content::Unsupported { .. }
                | Content::Call { .. }
                | Content::Poll { .. }
                | Content::Buttons { .. }
                | Content::List { .. }
                | Content::Template { .. }
        ) {
            self.emit(Event::Error("This message cannot be forwarded".to_owned()));
            return;
        }
        let Ok(Some(raw)) = self.archive.raw(&from_chat, &message_id) else {
            self.emit(Event::Error(
                "The original message data is not available to forward".to_owned(),
            ));
            return;
        };
        let Ok(original) = wa::Message::decode_from_slice(&raw) else {
            self.emit(Event::Error(
                "The original message data could not be read".to_owned(),
            ));
            return;
        };
        // whatsapp-rust owns the forwarding rules: unwrap transient wrappers,
        // strip quote chains and secrets, and retain reusable media metadata.
        let (message, expiration) =
            outgoing_forward(&original, self.ephemeral_expiration(&to_chat));
        let id = client.generate_message_id().into_string();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        let mentions = self.mentions_of(&mentioned_of(&message));
        let thumbnail = thumbnail_of(&message).or_else(|| {
            source
                .thumbnail
                .clone()
                .filter(|bytes| crate::native_media::is_inline_thumbnail(bytes))
        });
        let row = forwarded_row(
            source,
            to_chat.clone(),
            self.me(),
            id.clone(),
            crate::util::now(),
            mentions,
            thumbnail,
        );
        self.store_message_with_expiry(row, Some(message.encode_to_vec()), None, expiration);
        self.forward_tails.retain(|_, send| !send.is_finished());
        let previous = self.forward_tails.remove(&to_chat);
        let destination = to_chat.clone();
        let send = send_outgoing(
            OutgoingSession {
                client,
                commands: self.commands.clone(),
                generation: session_generation,
                generation_shared: session_generation_shared,
            },
            to_chat,
            jid,
            id,
            message,
            expiration,
        );
        let tail = tokio::spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            send.await
        });
        self.forward_tails.insert(destination, tail);
    }
}

impl Worker {
    pub(super) fn edit_text(
        &mut self,
        chat: ChatId,
        id: String,
        text: String,
        mentions: Vec<String>,
    ) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            self.emit(Event::Edited {
                chat,
                id,
                success: false,
            });
            return;
        };
        let content = Content::text(text.clone());
        let mention_rows = self.mentions_of(&mentions);
        let mut message = outgoing_text(text, None, &mentions);
        self.apply_ephemeral(&chat, &mut message);
        let commands = self.commands.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        let session_generation = self.session_generation;
        let session_generation_shared = self.session_generation_shared.clone();
        tokio::spawn(async move {
            let success = client
                .edit_message_raw(jid, id.clone(), message, Default::default())
                .await
                .is_ok();
            let _ = Completion {
                generation: session_generation,
                done: Done::Edited {
                    chat: chat.clone(),
                    id,

                    success,
                    content,
                    mentions: mention_rows,
                },
            }
            .send(&commands);
            if !success && session_generation_shared.load(Ordering::Acquire) == session_generation {
                let _ = events.send(Event::Error("Could not edit the message".to_owned()));
                waker.wake();
            }
        });
    }
}

impl Worker {
    /// Archives and sends an uploaded attachment message.
    pub(super) fn outbound(
        &mut self,
        chat: ChatId,
        session_generation: u64,
        row: Message,
        raw: Vec<u8>,
    ) {
        let chat = self.canonical_str(&chat);
        if self.archive_cleanup_failed {
            return;
        }
        // A sticker's pending row is already shown; fail it rather than
        // leave it pending forever.
        let fail = |worker: &mut Self, error: &str| {
            if let Ok(true) =
                worker
                    .archive
                    .set_status(&chat, &row.id, Delivery::Failed, crate::util::now())
            {
                worker.emit_message(&chat, &row.id);
            }
            worker.emit(Event::Error(error.to_owned()));
        };
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            fail(self, "Not connected to WhatsApp");
            return;
        };
        let Ok(mut message) = wa::Message::decode_from_slice(&raw) else {
            fail(self, "Could not encode the attachment");
            return;
        };
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let raw = message.encode_to_vec();
        let id = row.id.clone();
        self.store_message_with_expiry(row, Some(raw), None, expiration);
        let session_generation_shared = self.session_generation_shared.clone();
        tokio::spawn(send_outgoing(
            OutgoingSession {
                client,
                commands: self.commands.clone(),
                generation: session_generation,
                generation_shared: session_generation_shared,
            },
            chat,
            jid,
            id,
            message,
            expiration,
        ));
    }

    pub(super) fn outbound_batch(
        &mut self,
        chat: ChatId,
        session_generation: u64,
        row: Message,
        raw: Vec<u8>,
        sent: tokio::sync::mpsc::UnboundedSender<bool>,
    ) {
        let chat = self.canonical_str(&chat);
        if self.archive_cleanup_failed {
            let _ = sent.send(false);
            return;
        }
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(&chat)) else {
            let _ = sent.send(false);
            return;
        };
        let Ok(mut message) = wa::Message::decode_from_slice(&raw) else {
            let _ = sent.send(false);
            return;
        };
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let raw = message.encode_to_vec();
        let id = row.id.clone();
        self.store_message_with_expiry(row, Some(raw), None, expiration);
        let commands = self.commands.clone();
        let session_generation_shared = self.session_generation_shared.clone();
        tokio::spawn(async move {
            let success = send_outgoing(
                OutgoingSession {
                    client,
                    commands,
                    generation: session_generation,
                    generation_shared: session_generation_shared,
                },
                chat,
                jid,
                id,
                message,
                expiration,
            )
            .await;
            let _ = sent.send(success);
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn chat_tag_golden_lowercase_digest_prefix() {
        assert_eq!(super::chat_tag("abc"), "ba7816bf");
    }
    #[test]
    fn staging_entropy_golden_and_failure() {
        let dir = std::path::Path::new("/synthetic");
        let path = super::download_staging_path_with(dir, |bytes| {
            *bytes = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 255];
            Ok::<(), &str>(())
        })
        .unwrap();
        assert_eq!(
            path,
            dir.join(".download-000102030405060708090a0b0c0d0eff.tmp")
        );
        assert_eq!(
            super::download_staging_path_with(dir, |_| Err::<(), _>("entropy unavailable")),
            Err("entropy unavailable")
        );
    }
    use super::*;

    #[tokio::test]
    async fn snapshot_is_stable_when_source_changes_and_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        std::fs::write(&source, b"original").unwrap();
        let generation = AtomicU64::new(1);
        let lock = tokio::sync::Mutex::new(());
        let staging = snapshot_session_file(&source, dir.path(), 1, &generation, &lock)
            .await
            .unwrap();
        let path = staging.path().to_owned();
        std::fs::write(&source, b"changed").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        drop(staging);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn cancelled_preparation_removes_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        std::fs::write(&source, b"synthetic").unwrap();
        let directory = dir.path().to_owned();
        let (send, receive) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let generation = AtomicU64::new(1);
            let lock = tokio::sync::Mutex::new(());
            let staging = snapshot_session_file(&source, &directory, 1, &generation, &lock)
                .await
                .unwrap();
            send.send(staging.path().to_owned()).unwrap();
            std::future::pending::<()>().await;
            drop(staging);
        });
        let path = receive.await.unwrap();
        task.abort();
        let _ = task.await;
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn invalidated_snapshot_cannot_be_promoted() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        std::fs::write(&source, b"synthetic").unwrap();
        let generation = AtomicU64::new(1);
        let lock = tokio::sync::Mutex::new(());
        let staging = snapshot_session_file(&source, dir.path(), 1, &generation, &lock)
            .await
            .unwrap();
        let path = staging.path().to_owned();
        generation.store(2, Ordering::Release);
        assert!(
            promote_session_snapshot(staging, &destination, 1, &generation, &lock)
                .await
                .is_err()
        );
        assert!(!path.exists());
        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn snapshot_promotion_preserves_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("attachment.pdf");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&destination, b"existing").unwrap();
        let generation = AtomicU64::new(1);
        let lock = tokio::sync::Mutex::new(());
        let staging = snapshot_session_file(&source, dir.path(), 1, &generation, &lock)
            .await
            .unwrap();
        let staging_path = staging.path().to_owned();
        let promoted = promote_session_snapshot(staging, &destination, 1, &generation, &lock)
            .await
            .unwrap();
        assert_ne!(promoted, destination);
        assert_eq!(std::fs::read(destination).unwrap(), b"existing");
        assert_eq!(std::fs::read(promoted).unwrap(), b"new");
        assert!(!staging_path.exists());
    }

    #[tokio::test]
    async fn encrypted_file_source_supports_independent_retry_offsets() {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        use whatsapp_rust::wacore::upload::UploadSource;

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let plaintext = vec![42; 32769];
        std::fs::write(&source, &plaintext).unwrap();
        let generation = AtomicU64::new(1);
        let lock = tokio::sync::Mutex::new(());
        let snapshot = snapshot_session_file(&source, dir.path(), 1, &generation, &lock)
            .await
            .unwrap();
        let (encrypted, info) = encrypt_snapshot(&snapshot, MediaType::Document)
            .await
            .unwrap();
        let encrypted_path = encrypted.file.path().to_owned();
        let mut all = Vec::new();
        encrypted
            .reader_from(0)
            .unwrap()
            .read_to_end(&mut all)
            .unwrap();
        let mut partial = Vec::new();
        encrypted
            .reader_from(17)
            .unwrap()
            .read_to_end(&mut partial)
            .unwrap();
        assert_eq!(partial, all[17..]);
        assert_eq!(encrypted.len(), all.len() as u64);
        assert_eq!(info.file_length, plaintext.len() as u64);
        assert_eq!(
            info.file_sha256,
            <[u8; 32]>::from(Sha256::digest(&plaintext))
        );
        assert_eq!(info.file_enc_sha256, <[u8; 32]>::from(Sha256::digest(&all)));
        drop(encrypted);
        assert!(!encrypted_path.exists());
    }

    #[tokio::test]
    async fn retrying_uploader_owns_source_until_all_attempts_finish() {
        use std::io::Read;
        use whatsapp_rust::wacore::upload::UploadSource;

        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source");
        std::fs::write(&input, vec![7; 8192]).unwrap();
        let generation = AtomicU64::new(1);
        let lock = tokio::sync::Mutex::new(());
        let snapshot = snapshot_session_file(&input, dir.path(), 1, &generation, &lock)
            .await
            .unwrap();
        let (source, _) = encrypt_snapshot(&snapshot, MediaType::Document)
            .await
            .unwrap();
        let path = source.file.path().to_owned();
        let expected = std::fs::read(&path).unwrap();
        let uploader = async move {
            let source = std::sync::Arc::new(source);
            for offset in [0, 31] {
                let source = source.clone();
                let attempt = tokio::task::spawn_blocking(move || {
                    let mut bytes = Vec::new();
                    source.reader_from(offset)?.read_to_end(&mut bytes)?;
                    Ok::<_, std::io::Error>(bytes)
                })
                .await
                .unwrap()
                .unwrap();
                assert_eq!(attempt, expected[offset as usize..]);
                let result = if offset == 0 {
                    Err("synthetic failure")
                } else {
                    Ok(())
                };
                if result.is_ok() {
                    return;
                }
            }
            panic!("retry did not succeed");
        };
        uploader.await;
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn sent_photos_are_reencoded_upright_without_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            7,
            5,
            image::Rgb([12, 34, 56]),
        ));
        // A synthetic EXIF block asking for a quarter turn.
        let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let plain = encode_jpeg(&image, 88).unwrap();
        let mut tagged = plain[..2].to_vec();
        tagged.extend_from_slice(&[0xff, 0xe1, 0, exif.len() as u8 + 2]);
        tagged.extend_from_slice(exif);
        tagged.extend_from_slice(&plain[2..]);
        let path = dir.path().join("image.jpg");
        std::fs::write(&path, &tagged).unwrap();
        let generation = AtomicU64::new(1);
        let lock = tokio::sync::Mutex::new(());
        let snapshot = snapshot_session_file(&path, dir.path(), 1, &generation, &lock)
            .await
            .unwrap();
        let photo = transform_photo_snapshot(snapshot, PHOTO_MAX_SIDE)
            .await
            .unwrap();
        assert_eq!((photo.width, photo.height), (5, 7));
        assert!(photo.thumbnail.is_some());
        let sent = std::fs::read(photo.snapshot.path()).unwrap();
        assert!(!sent.windows(4).any(|window| window == b"Exif"));
    }

    #[test]
    fn large_photos_are_reduced_to_standard_quality() {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::new(3200, 1200));
        let bytes = encode_jpeg(&image, 88).unwrap();
        let reader = image::ImageReader::new(std::io::Cursor::new(bytes));
        let reduced = standard_photo(reader, PHOTO_MAX_SIDE).unwrap();
        assert_eq!((reduced.width(), reduced.height()), (1600, 600));
    }

    #[tokio::test]
    #[ignore = "synthetic 200 MB memory measurement"]
    async fn synthetic_large_document_streams_to_disk() {
        use whatsapp_rust::wacore::upload::UploadSource;

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let size = 200_000_000;
        std::fs::File::create(&source)
            .unwrap()
            .set_len(size)
            .unwrap();
        let generation = AtomicU64::new(1);
        let lock = tokio::sync::Mutex::new(());
        let snapshot = snapshot_session_file(&source, dir.path(), 1, &generation, &lock)
            .await
            .unwrap();
        let (encrypted, info) = encrypt_snapshot(&snapshot, MediaType::Document)
            .await
            .unwrap();
        assert_eq!(info.file_length, size);
        assert_eq!(encrypted.len(), size + 26);
    }

    #[test]
    fn the_last_resort_rename_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join(".download.tmp");
        let taken = dir.path().join("taken.pdf");
        let free = dir.path().join("free.pdf");
        std::fs::write(&staged, b"new").unwrap();
        std::fs::write(&taken, b"old").unwrap();

        let refused = rename_if_absent(&staged, &taken).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&taken).unwrap(), b"old");

        rename_if_absent(&staged, &free).unwrap();
        assert_eq!(std::fs::read(&free).unwrap(), b"new");
        assert!(!staged.exists());
    }

    fn aged(path: &Path, age: Duration) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }

    #[test]
    fn staging_names_match_only_the_generated_pattern() {
        let dir = Path::new("/cache");
        for _ in 0..32 {
            let staged = download_staging_path(dir).expect("synthetic staging entropy");
            assert!(is_staging_name(staged.file_name().unwrap()), "{staged:?}");
        }
        let temporary = tempfile::tempdir().unwrap();
        let upload = upload_staging_file(temporary.path()).unwrap();
        assert!(is_upload_staging_name(upload.path().file_name().unwrap()));
        let token = "0123456789abcdef0123456789abcdef";
        for name in [
            format!("download-{token}.tmp"),
            format!(".download-{token}.tmp.pdf"),
            format!(".download-{token}"),
            format!(".download-{}.tmp", &token[1..]),
            format!(".download-{token}0.tmp"),
            format!(".download-{}.tmp", token.to_ascii_uppercase()),
            ".download-0123456789abcdef0123456789abcdeg.tmp".to_owned(),
            ".download-.tmp".to_owned(),
            "ABC-0b617fa3-invoice.pdf".to_owned(),
        ] {
            assert!(!is_staging_name(std::ffi::OsStr::new(&name)), "{name}");
        }
    }

    #[test]
    fn stale_staging_files_are_removed_and_everything_else_kept() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("media");
        std::fs::create_dir(&dir).unwrap();
        let hour = Duration::from_secs(60 * 60);

        let stale = download_staging_path(&dir).expect("synthetic staging entropy");
        std::fs::write(&stale, b"interrupted").unwrap();
        aged(&stale, 2 * hour);

        let stale_upload = upload_staging_file(&dir).unwrap();
        aged(stale_upload.path(), 2 * hour);

        let recent = download_staging_path(&dir).expect("synthetic staging entropy");
        std::fs::write(&recent, b"still streaming").unwrap();
        aged(&recent, Duration::from_secs(10 * 60));

        let attachment = dir.join("ABC-0b617fa3-invoice.pdf");
        std::fs::write(&attachment, b"kept").unwrap();
        aged(&attachment, 48 * hour);
        let lookalike = dir.join(".download-notatoken.tmp");
        std::fs::write(&lookalike, b"kept").unwrap();
        aged(&lookalike, 48 * hour);

        let outside = root.path().join("outside.pdf");
        std::fs::write(&outside, b"outside").unwrap();
        aged(&outside, 48 * hour);
        let link = download_staging_path(&dir).expect("synthetic staging entropy");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let old = rustix::fs::Timespec {
            tv_sec: (std::time::SystemTime::now() - 48 * hour)
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64,
            tv_nsec: 0,
        };
        rustix::fs::utimensat(
            rustix::fs::CWD,
            &link,
            &rustix::fs::Timestamps {
                last_access: old,
                last_modification: old,
            },
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .unwrap();

        let nested_dir = download_staging_path(&dir).expect("synthetic staging entropy");
        std::fs::create_dir(&nested_dir).unwrap();
        let nested = download_staging_path(&nested_dir).expect("synthetic staging entropy");
        std::fs::write(&nested, b"nested").unwrap();
        aged(&nested, 48 * hour);
        let subdir = dir.join("sub");
        std::fs::create_dir(&subdir).unwrap();
        let in_subdir = download_staging_path(&subdir).expect("synthetic staging entropy");
        std::fs::write(&in_subdir, b"nested").unwrap();
        aged(&in_subdir, 48 * hour);

        let removed = remove_stale_staging_files(&dir, hour, std::time::SystemTime::now());

        assert_eq!(removed, 2);
        assert!(!stale.exists());
        assert!(!stale_upload.path().exists());
        for kept in [
            &recent,
            &attachment,
            &lookalike,
            &outside,
            &nested,
            &in_subdir,
        ] {
            assert!(kept.exists(), "{kept:?}");
        }
        let link_metadata = link.symlink_metadata().unwrap();
        assert!(link_metadata.file_type().is_symlink());
        assert!(link_metadata.modified().unwrap() < std::time::SystemTime::now() - hour);
        assert!(nested_dir.is_dir());
    }

    #[test]
    fn a_missing_media_directory_removes_nothing() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            remove_stale_staging_files(
                &root.path().join("absent"),
                Duration::from_secs(1),
                std::time::SystemTime::now()
            ),
            0
        );
    }

    /// An H.264 MP4 without sound, or `None` where the encoder is not installed.
    fn synthetic_mp4(directory: &Path, width: u32, height: u32) -> Option<PathBuf> {
        use gstreamer::prelude::*;
        let path = directory.join(format!("clip-{width}x{height}.mp4"));
        let built = gstreamer::init().is_ok()
            && gstreamer::parse::launch(&format!(
                "videotestsrc num-buffers=10 \
                 ! video/x-raw,width={width},height={height},framerate=10/1 \
                 ! openh264enc ! h264parse ! mp4mux ! filesink location={}",
                path.display()
            ))
            .is_ok_and(|pipeline| {
                let finished = pipeline.set_state(gstreamer::State::Playing).is_ok()
                    && pipeline
                        .bus()
                        .and_then(|bus| {
                            bus.timed_pop_filtered(
                                gstreamer::ClockTime::from_seconds(20),
                                &[gstreamer::MessageType::Eos, gstreamer::MessageType::Error],
                            )
                        })
                        .is_some_and(|message| {
                            matches!(message.view(), gstreamer::MessageView::Eos(_))
                        });
                let _ = pipeline.set_state(gstreamer::State::Null);
                finished
            });
        if !built {
            assert!(std::env::var_os("ZAPTIDE_REQUIRE_GST").is_none());
        }
        built.then_some(path)
    }

    fn staged(directory: &Path, bytes: &[u8]) -> tempfile::NamedTempFile {
        let staging = upload_staging_file(directory).unwrap();
        std::fs::write(staging.path(), bytes).unwrap();
        staging
    }

    fn recorded() -> (Progress, std::sync::Arc<std::sync::Mutex<Vec<f64>>>) {
        let seen = std::sync::Arc::<std::sync::Mutex<Vec<f64>>>::default();
        let sink = seen.clone();
        let progress: Progress = std::sync::Arc::new(move |done| sink.lock().unwrap().push(done));
        (progress, seen)
    }

    #[test]
    fn upload_progress_covers_only_its_share_of_the_send() {
        use whatsapp_rust::wacore::upload::UploadSource;
        let dir = tempfile::tempdir().unwrap();
        let (progress, seen) = recorded();
        let source = FileUploadSource {
            file: staged(dir.path(), b"0123456789"),
            len: 10,
            progress: Some(progress_step(&progress, 0.5, 1.0)),
        };
        let mut rest = Vec::new();
        std::io::Read::read_to_end(&mut source.reader_from(4).unwrap(), &mut rest).unwrap();
        assert_eq!(rest, b"456789");
        assert_eq!(source.len(), 10);
        assert_eq!(seen.lock().unwrap().last(), Some(&1.0));
        assert!(seen.lock().unwrap().iter().all(|done| *done >= 0.5));
    }

    #[test]
    fn photos_are_shrunk_to_the_requested_side() {
        let picture = image::DynamicImage::new_rgb8(400, 200);
        let bytes = encode_jpeg(&picture, 80).unwrap();
        let read = |side| {
            standard_photo(
                image::ImageReader::new(std::io::Cursor::new(bytes.clone())),
                side,
            )
            .unwrap()
        };
        assert_eq!((read(100).width(), read(100).height()), (100, 50));
        assert_eq!(read(1000).width(), 400);
        let broken = image::ImageReader::new(std::io::Cursor::new(b"not a picture".to_vec()));
        assert!(standard_photo(broken, 100).is_err());
    }

    #[tokio::test]
    async fn media_snapshots_are_scrubbed_or_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut tagged = b"ID3\x04\0\0\0\0\0\x06secret".to_vec();
        tagged.extend_from_slice(&[0xff, 0xfb, 1, 2, 3]);
        let cleaned = scrub_snapshot(staged(dir.path(), &tagged)).await.unwrap();
        let bytes = std::fs::read(cleaned.path()).unwrap();
        assert!(!bytes.windows(6).any(|window| window == b"secret"));
        let refused = scrub_snapshot(staged(dir.path(), b"unknown container")).await;
        assert_eq!(refused.err().unwrap(), crate::media_metadata::REFUSED);
    }

    #[test]
    fn rows_for_files_still_uploading_match_how_they_will_be_sent() {
        let dir = tempfile::tempdir().unwrap();
        let row = |name: &str, document: bool| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"synthetic").unwrap();
            upload_preview("id".into(), "chat", "me", &path, document, None, None)
        };
        assert!(matches!(row("a.png", false).content, Content::Image { .. }));
        assert!(matches!(row("a.mp4", false).content, Content::Video { .. }));
        assert!(matches!(row("a.mp3", false).content, Content::Audio { .. }));
        assert!(matches!(
            row("a.gif", false).content,
            Content::Document { .. }
        ));
        assert!(matches!(
            row("a.png", true).content,
            Content::Document { .. }
        ));
        let pending = row("a.pdf", false);
        assert_eq!(pending.status, Delivery::Pending);
        assert!(pending.from_me);
        assert_eq!(pending.content.media().map(|media| media.size), Some(9));
    }

    #[tokio::test]
    async fn chat_videos_are_converted_only_when_they_do_not_fit() {
        let dir = tempfile::tempdir().unwrap();
        let (Some(small), Some(large)) = (
            synthetic_mp4(dir.path(), 320, 240),
            synthetic_mp4(dir.path(), 1280, 720),
        ) else {
            return;
        };
        let (progress, seen) = recorded();

        let fits = prepare_chat_video(
            staged(dir.path(), &std::fs::read(&small).unwrap()),
            small.clone(),
            "video/mp4".into(),
            false,
            progress.clone(),
        )
        .await
        .unwrap();
        assert_eq!(fits.size, None);
        assert_eq!(fits.seconds, Some(1));
        assert_eq!(seen.lock().unwrap().last(), Some(&1.0));

        let converted = prepare_chat_video(
            staged(dir.path(), &std::fs::read(&large).unwrap()),
            large.with_extension("mov"),
            "video/quicktime".into(),
            false,
            progress.clone(),
        )
        .await
        .unwrap();
        assert_eq!(converted.mime, "video/mp4");
        let (width, height) = converted.size.unwrap();
        assert!(width.max(height) < 1280);

        let broken = prepare_chat_video(
            staged(dir.path(), b"not a video"),
            dir.path().join("broken.mp4"),
            "video/mp4".into(),
            true,
            progress,
        )
        .await;
        assert_eq!(broken.err().unwrap(), CONVERT_FAILED);

        let poster = video_poster(small).await.unwrap();
        assert_eq!(poster.size, (320, 240));
        assert!(poster.wire.is_some() && poster.local.is_some());
        assert!(video_poster(dir.path().join("missing.mp4")).await.is_none());
    }
}
