//! Turns a video into what every WhatsApp client plays: an MP4 with H.264
//! Main profile video without B-frames and at most one AAC audio track.
//!
//! Meta documents H.264 and AAC as the only codecs, and says Android cannot
//! play High profile with B-frames. Cutting and muting go through here too:
//! re-encoding cuts on the exact frame and keeps sound and picture together.

use gstreamer as gst;
use gstreamer::prelude::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Size and bitrate of the encoded picture.
#[derive(Clone, Copy)]
pub(crate) struct Quality {
    /// Longest side, in pixels.
    max_side: i32,
    /// In kbit/s.
    kbits: u32,
}

impl Quality {
    /// A 90 second status stays far below the upload limit.
    pub(crate) const STATUS: Self = Self {
        max_side: 1280,
        kbits: 2500,
    };
    /// Chat videos sent in standard quality.
    pub(crate) const STANDARD: Self = Self {
        max_side: 848,
        kbits: 1500,
    };
    /// Chat videos sent in HD.
    pub(crate) const HD: Self = Self {
        max_side: 1280,
        kbits: 4000,
    };
}
const AUDIO_BITS: u32 = 128_000;
/// How long a file may take to list its streams.
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
/// A conversion still running after this is given up.
const LIMIT: Duration = Duration::from_secs(30 * 60);
const POLL: Duration = Duration::from_millis(200);

/// What to keep of the source.
#[derive(Clone)]
pub(crate) struct Cut {
    /// Seconds from the beginning of the source.
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) mute: bool,
    pub(crate) quality: Quality,
    /// Still image laid over every frame, when the sender placed one.
    pub(crate) overlay: Option<std::path::PathBuf>,
}

/// Whether the file can be sent as it is. Blocks for up to a few seconds:
/// call it off the UI thread.
pub(crate) fn is_whatsapp_ready(path: &Path) -> bool {
    let mp4 = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["mp4", "m4v", "3gp"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        });
    mp4 && streams(path).is_some_and(|streams| playable(&streams))
}

/// The picture size of an MP4 file.
pub(crate) fn picture_size(path: &Path) -> Option<(u32, u32)> {
    streams(path)?.iter().find_map(|caps| {
        let structure = caps.structure(0)?;
        let width = structure.get::<i32>("width").ok()?;
        let height = structure.get::<i32>("height").ok()?;
        Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
    })
}

/// Whether a chat video can go out as it is: playable everywhere and no larger
/// than the chosen quality. `name` is the file the user picked, which may
/// differ from the staged copy being read.
pub(crate) fn fits_chat(path: &Path, name: &Path, quality: Quality) -> bool {
    let mp4 = name
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["mp4", "m4v", "3gp"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        });
    mp4 && streams(path).is_some_and(|streams| playable(&streams))
        && picture_size(path)
            .is_some_and(|(width, height)| width.max(height) <= quality.max_side as u32)
}

/// The stream formats of an MP4 file, or `None` when it cannot be read.
fn streams(path: &Path) -> Option<Vec<gst::Caps>> {
    gst::init().ok()?;
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("filesrc").build().ok()?;
    source.set_property("location", path.to_string_lossy().to_string());
    let demux = gst::ElementFactory::make("qtdemux").build().ok()?;
    pipeline.add_many([&source, &demux]).ok()?;
    source.link(&demux).ok()?;

    let found: Arc<Mutex<Vec<gst::Caps>>> = Arc::default();
    let seen = Arc::clone(&found);
    demux.connect_pad_added(move |_, pad| {
        let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
        if let Ok(mut seen) = seen.lock() {
            seen.push(caps);
        }
    });
    let (done, finished) = mpsc::channel();
    demux.connect_no_more_pads(move |_| {
        let _ = done.send(());
    });

    let bus = pipeline.bus()?;
    pipeline.set_state(gst::State::Paused).ok()?;
    let started = Instant::now();
    let complete = loop {
        if finished.recv_timeout(Duration::from_millis(20)).is_ok() {
            break true;
        }
        if bus.pop_filtered(&[gst::MessageType::Error]).is_some()
            || started.elapsed() > PROBE_TIMEOUT
        {
            break false;
        }
    };
    let _ = pipeline.set_state(gst::State::Null);
    if !complete {
        return None;
    }
    found.lock().ok().map(|found| found.clone())
}

/// One H.264 picture track in a profile Android plays, and no sound or one
/// AAC track.
fn playable(streams: &[gst::Caps]) -> bool {
    let (mut video, mut audio) = (0, 0);
    for structure in streams.iter().filter_map(|caps| caps.structure(0)) {
        let name = structure.name().as_str();
        if name.starts_with("video/") {
            video += 1;
            let profile = structure.get::<&str>("profile").unwrap_or_default();
            if name != "video/x-h264"
                || !["constrained-baseline", "baseline", "main"].contains(&profile)
            {
                return false;
            }
        } else if name.starts_with("audio/") {
            audio += 1;
            let aac = name == "audio/mpeg"
                && structure
                    .get::<i32>("mpegversion")
                    .is_ok_and(|version| version == 4);
            if !aac {
                return false;
            }
        }
    }
    video == 1 && audio <= 1
}

/// The encoded size: at most `max_side` on the long side, both sides even.
fn encoded_size(width: i32, height: i32, max_side: i32) -> (i32, i32) {
    let scale = (f64::from(max_side) / f64::from(width.max(height).max(1))).min(1.0);
    let even = |side: i32| (((f64::from(side) * scale / 2.0).round() as i32) * 2).max(2);
    (even(width), even(height))
}

/// What the streaming threads report back.
#[derive(Default)]
struct Progress {
    /// Source time of the latest picture seen, in nanoseconds.
    position: AtomicU64,
    video_frames: AtomicU64,
    audio_buffers: AtomicU64,
    has_audio: AtomicBool,
    video_taken: AtomicBool,
    audio_taken: AtomicBool,
}

/// Writes the chosen stretch of `source` to `dest`. `report` receives the
/// fraction done; setting `cancelled` stops early. Blocks until done: call
/// it off the UI thread. `dest` is removed when this fails.
pub(crate) fn transcode(
    source: &Path,
    dest: &Path,
    cut: Cut,
    cancelled: &AtomicBool,
    report: impl Fn(f64),
) -> Result<(), String> {
    let result = convert(source, dest, cut, cancelled, report);
    if let Err(error) = &result {
        log::warn!("video conversion failed: {error}");
        let _ = std::fs::remove_file(dest);
    }
    result
}

fn make(factory: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(factory)
        .build()
        .map_err(|_| format!("GStreamer element {factory} is missing"))
}

fn filter(caps: &str) -> Result<gst::Element, String> {
    let element = make("capsfilter")?;
    element.set_property_from_str("caps", caps);
    Ok(element)
}

fn convert(
    source: &Path,
    dest: &Path,
    cut: Cut,
    cancelled: &AtomicBool,
    report: impl Fn(f64),
) -> Result<(), String> {
    if cut.end <= cut.start {
        return Err("The range is empty".to_owned());
    }
    gst::init().map_err(|error| error.to_string())?;
    let to_time = |seconds: f64| gst::ClockTime::from_nseconds((seconds.max(0.0) * 1e9) as u64);
    let range = (to_time(cut.start), to_time(cut.end));

    let pipeline = gst::Pipeline::new();
    let decode = make("uridecodebin")?;
    let uri = gst::glib::filename_to_uri(source, None).map_err(|error| error.to_string())?;
    decode.set_property("uri", uri.as_str());
    // Hardware decoders can hand out memory the software converters cannot map.
    if decode.has_property("force-sw-decoders") {
        decode.set_property("force-sw-decoders", true);
    }
    let mux = make("mp4mux")?;
    mux.set_property("faststart", true);
    let sink = make("filesink")?;
    sink.set_property("location", dest.to_string_lossy().to_string());
    pipeline
        .add_many([&decode, &mux, &sink])
        .map_err(|error| error.to_string())?;
    mux.link(&sink).map_err(|error| error.to_string())?;

    let progress: Arc<Progress> = Arc::default();
    let failure: Arc<Mutex<Option<String>>> = Arc::default();
    {
        let (pipeline, mux) = (pipeline.downgrade(), mux.downgrade());
        let (progress, failure) = (Arc::clone(&progress), Arc::clone(&failure));
        decode.connect_pad_added(move |_, pad| {
            let (Some(pipeline), Some(mux)) = (pipeline.upgrade(), mux.upgrade()) else {
                return;
            };
            if let Err(error) = add_branch(&pipeline, &mux, pad, range, cut.clone(), &progress)
                && let Ok(mut failure) = failure.lock()
            {
                failure.get_or_insert(error);
            }
        });
    }

    let bus = pipeline.bus().ok_or_else(|| "No message bus".to_owned())?;
    pipeline
        .set_state(gst::State::Playing)
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    let outcome = loop {
        if cancelled.load(Ordering::Acquire) {
            break Err("Cancelled".to_owned());
        }
        if let Some(error) = failure.lock().ok().and_then(|failure| failure.clone()) {
            break Err(error);
        }
        if started.elapsed() > LIMIT {
            break Err("Converting took too long".to_owned());
        }
        let message = bus.timed_pop_filtered(
            gst::ClockTime::from_nseconds(POLL.as_nanos() as u64),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        match message.as_ref().map(|message| message.view()) {
            Some(gst::MessageView::Eos(_)) => break Ok(()),
            Some(gst::MessageView::Error(error)) => break Err(error.error().to_string()),
            _ => {}
        }
        let position = progress.position.load(Ordering::Acquire) as f64;
        report((position / range.1.nseconds().max(1) as f64).clamp(0.0, 1.0));
    };
    let _ = pipeline.set_state(gst::State::Null);
    outcome?;

    if progress.video_frames.load(Ordering::Acquire) == 0 {
        return Err("The video has no picture in that range".to_owned());
    }
    // Never post a clip that silently lost its sound.
    if progress.has_audio.load(Ordering::Acquire)
        && progress.audio_buffers.load(Ordering::Acquire) == 0
    {
        return Err("The sound could not be converted".to_owned());
    }
    Ok(())
}

/// The H.264 encoder and the profile asked of it: x264 where installed, else
/// OpenH264, as calls do. Some builds ship only one of them.
fn video_encoder(kbits: u32) -> Result<(gst::Element, &'static str), String> {
    if let Ok(encoder) = make("x264enc") {
        encoder.set_property_from_str("speed-preset", "veryfast");
        encoder.set_property_from_str("bitrate", &kbits.to_string());
        encoder.set_property_from_str("bframes", "0");
        encoder.set_property_from_str("key-int-max", "60");
        return Ok((encoder, "video/x-h264,profile=main"));
    }
    // OpenH264 has no B-frames, and counts its bitrate in bits.
    let encoder = make("openh264enc")?;
    encoder.set_property_from_str("rate-control", "bitrate");
    encoder.set_property_from_str("bitrate", &(kbits * 1000).to_string());
    encoder.set_property_from_str("gop-size", "60");
    Ok((
        encoder,
        "video/x-h264,profile=(string){ constrained-baseline, baseline, main }",
    ))
}

/// The first AAC encoder installed.
fn audio_encoder() -> Result<gst::Element, String> {
    let encoder = ["avenc_aac", "fdkaacenc", "voaacenc"]
        .into_iter()
        .find_map(|name| make(name).ok())
        .ok_or_else(|| "No AAC encoder is installed".to_owned())?;
    encoder.set_property_from_str("bitrate", &AUDIO_BITS.to_string());
    Ok(encoder)
}

/// Connects one decoded stream to the muxer through its encoder. Only the
/// first picture and the first sound are kept.
fn add_branch(
    pipeline: &gst::Pipeline,
    mux: &gst::Element,
    pad: &gst::Pad,
    range: (gst::ClockTime, gst::ClockTime),
    cut: Cut,
    progress: &Arc<Progress>,
) -> Result<(), String> {
    let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
    let structure = caps
        .structure(0)
        .ok_or_else(|| "A stream has no format".to_owned())?;
    let name = structure.name().as_str();
    let is_video = name.starts_with("video/") && !progress.video_taken.swap(true, Ordering::AcqRel);
    let is_audio = !cut.mute
        && name.starts_with("audio/")
        && !progress.audio_taken.swap(true, Ordering::AcqRel);

    let queue = make("queue")?;
    let (elements, template) = if is_video {
        let side = cut.quality.max_side;
        let (width, height) = encoded_size(
            structure.get::<i32>("width").unwrap_or(side),
            structure.get::<i32>("height").unwrap_or(side),
            side,
        );
        // Phones record sideways and tag the turn; apply it to the pixels.
        let flip = make("videoflip")?;
        flip.set_property_from_str("video-direction", "auto");
        let (encoder, profile) = video_encoder(cut.quality.kbits)?;
        let mut elements = vec![
            queue,
            make("videoconvertscale")?,
            filter(&format!(
                "video/x-raw,format=I420,width={width},height={height}"
            ))?,
            flip,
        ];
        if let Some(overlay_path) = &cut.overlay {
            // Sized from the still itself: the editor previews the upright
            // frame, so its pixels already carry the turn flip applied.
            let (image_width, image_height) = image::ImageReader::open(overlay_path)
                .map_err(|error| error.to_string())?
                .into_dimensions()
                .map_err(|error| error.to_string())?;
            let (overlay_width, overlay_height) = encoded_size(
                image_width as i32,
                image_height as i32,
                cut.quality.max_side,
            );
            let overlay = make("gdkpixbufoverlay")?;
            overlay.set_property("location", overlay_path.to_string_lossy().to_string());
            overlay.set_property("overlay-width", overlay_width);
            overlay.set_property("overlay-height", overlay_height);
            overlay.set_property("offset-x", 0i32);
            overlay.set_property("offset-y", 0i32);
            overlay.set_property("alpha", 1.0f64);
            elements.push(overlay);
        }
        elements.push(encoder);
        elements.push(filter(profile)?);
        elements.push(make("h264parse")?);
        (elements, "video_%u")
    } else if is_audio {
        progress.has_audio.store(true, Ordering::Release);
        // The muxer waits for pictures while the encoder looks ahead; sound
        // must keep flowing meanwhile or the decoder stops.
        queue.set_property("max-size-buffers", 0u32);
        queue.set_property("max-size-bytes", 0u32);
        queue.set_property("max-size-time", 0u64);
        let encoder = audio_encoder()?;
        let elements = vec![
            queue,
            make("audioconvert")?,
            make("audioresample")?,
            filter("audio/x-raw,rate=48000,channels=(int)[1,2]")?,
            encoder,
            make("aacparse")?,
        ];
        (elements, "audio_%u")
    } else {
        // A stream left unconnected can stall the decoder: drain it.
        let drain = make("fakesink")?;
        drain.set_property("sync", false);
        drain.set_property("async", false);
        pipeline.add(&drain).map_err(|error| error.to_string())?;
        let input = drain
            .static_pad("sink")
            .ok_or_else(|| "No input pad".to_owned())?;
        pad.link(&input).map_err(|error| error.to_string())?;
        return drain
            .sync_state_with_parent()
            .map_err(|error| error.to_string());
    };

    pipeline
        .add_many(&elements)
        .map_err(|error| error.to_string())?;
    gst::Element::link_many(&elements).map_err(|error| error.to_string())?;
    let input = elements
        .first()
        .and_then(|element| element.static_pad("sink"))
        .ok_or_else(|| "No input pad".to_owned())?;
    let output = elements
        .last()
        .and_then(|element| element.static_pad("src"))
        .ok_or_else(|| "No output pad".to_owned())?;
    let mux_input = mux
        .request_pad_simple(template)
        .ok_or_else(|| "The muxer refused a stream".to_owned())?;
    output.link(&mux_input).map_err(|error| error.to_string())?;
    keep_range(&input, range, is_video, Arc::clone(progress));
    for element in &elements {
        element
            .sync_state_with_parent()
            .map_err(|error| error.to_string())?;
    }
    pad.link(&input).map_err(|error| error.to_string())?;
    Ok(())
}

/// Drops raw buffers outside `range` and moves the rest to start at zero.
/// Both streams are measured from the same instant, so they stay in step.
fn keep_range(
    pad: &gst::Pad,
    (start, end): (gst::ClockTime, gst::ClockTime),
    is_video: bool,
    progress: Arc<Progress>,
) {
    let source_segment: Mutex<Option<gst::FormattedSegment<gst::ClockTime>>> = Mutex::new(None);
    let mask = gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM;
    pad.add_probe(mask, move |_, info| {
        match &mut info.data {
            Some(gst::PadProbeData::Event(event)) => {
                let segment = match event.view() {
                    gst::EventView::Segment(event) => {
                        event.segment().downcast_ref::<gst::ClockTime>().cloned()
                    }
                    _ => None,
                };
                // The times below are rewritten, so the segment is too.
                if let Some(segment) = segment {
                    if let Ok(mut source) = source_segment.lock() {
                        *source = Some(segment);
                    }
                    *event =
                        gst::event::Segment::new(&gst::FormattedSegment::<gst::ClockTime>::new());
                }
                gst::PadProbeReturn::Ok
            }
            Some(gst::PadProbeData::Buffer(buffer)) => {
                let time = buffer
                    .pts()
                    .and_then(|pts| source_segment.lock().ok()?.as_ref()?.to_stream_time(pts));
                let Some(time) = time else {
                    return gst::PadProbeReturn::Drop;
                };
                if is_video {
                    progress
                        .position
                        .store(time.min(end).nseconds(), Ordering::Release);
                }
                if time < start || time >= end {
                    return gst::PadProbeReturn::Drop;
                }
                let buffer = buffer.make_mut();
                buffer.set_pts(time - start);
                buffer.set_dts(gst::ClockTime::NONE);
                let kept = if is_video {
                    &progress.video_frames
                } else {
                    &progress.audio_buffers
                };
                kept.fetch_add(1, Ordering::AcqRel);
                gst::PadProbeReturn::Ok
            }
            _ => gst::PadProbeReturn::Ok,
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn caps(streams: &[&str]) -> Vec<gst::Caps> {
        gst::init().expect("GStreamer should start");
        streams
            .iter()
            .map(|text| gst::Caps::from_str(text).expect("synthetic caps should parse"))
            .collect()
    }

    #[test]
    fn only_h264_without_high_profile_and_one_aac_track_is_sent_as_is() {
        let main = "video/x-h264,profile=(string)main";
        let aac = "audio/mpeg,mpegversion=(int)4";
        assert!(playable(&caps(&[main, aac])));
        assert!(playable(&caps(&[main])));
        assert!(!playable(&caps(&[aac])));
        assert!(!playable(&caps(&[
            "video/x-h264,profile=(string)high",
            aac
        ])));
        assert!(!playable(&caps(&["video/x-h265,profile=(string)main"])));
        assert!(!playable(&caps(&[main, "audio/x-opus"])));
        assert!(!playable(&caps(&[main, "audio/mpeg,mpegversion=(int)1"])));
        assert!(!playable(&caps(&[main, aac, aac])));
    }

    #[test]
    fn large_pictures_shrink_to_even_sides() {
        assert_eq!(encoded_size(1920, 1080, 1280), (1280, 720));
        assert_eq!(encoded_size(1080, 1920, 1280), (720, 1280));
        assert_eq!(encoded_size(641, 361, 1280), (642, 362));
        assert_eq!(encoded_size(1920, 1080, 848), (848, 478));
    }
}
