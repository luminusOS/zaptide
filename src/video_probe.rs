//! Reads a video file's length without playing it.

use gstreamer as gst;
use gstreamer::prelude::*;
use std::path::Path;
use std::time::Duration;

/// How long to wait for a file to report its length before giving up.
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// The video's length in seconds, or `None` when GStreamer cannot read it.
/// Blocks for up to a few seconds: call it off the UI thread.
pub(crate) fn duration_seconds(path: &Path) -> Option<f64> {
    gst::init().ok()?;
    let uri = gst::glib::filename_to_uri(path, None).ok()?;
    let audio = gst::ElementFactory::make("fakesink").build().ok()?;
    let video = gst::ElementFactory::make("fakesink").build().ok()?;
    let playbin = gst::ElementFactory::make("playbin")
        .property("uri", uri.as_str())
        .property("audio-sink", &audio)
        .property("video-sink", &video)
        .build()
        .ok()?;
    playbin.set_state(gst::State::Paused).ok()?;
    let bus = playbin.bus()?;
    let message = bus.timed_pop_filtered(
        gst::ClockTime::from_nseconds(PROBE_TIMEOUT.as_nanos() as u64),
        &[gst::MessageType::AsyncDone, gst::MessageType::Error],
    );
    let prerolled = message
        .as_ref()
        .is_some_and(|message| matches!(message.view(), gst::MessageView::AsyncDone(_)));
    let length = prerolled
        .then(|| playbin.query_duration::<gst::ClockTime>())
        .flatten();
    let _ = playbin.set_state(gst::State::Null);
    length.map(|length| length.nseconds() as f64 / 1_000_000_000.0)
}
