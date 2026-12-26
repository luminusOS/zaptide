use super::*;
use std::os::unix::net::UnixStream;

pub(super) fn connect() -> OwnedFd {
    let path = std::env::var_os("ZAPTIDE_TEST_PIPEWIRE").unwrap();
    UnixStream::connect(path).unwrap().into()
}

pub(super) struct Camera {
    pipeline: gst::Pipeline,
    _connection: OwnedFd,
}

impl Camera {
    pub(super) fn new(name: &str, jpeg: bool) -> Self {
        let connection = connect();
        let encoder = if jpeg { "jpegenc !" } else { "" };
        let pipeline = crate::calls::pipeline_from(&format!(
            "videotestsrc is-live=true ! video/x-raw,format=YUY2,width=640,height=480,framerate=30/1 ! \
             {encoder} pipewiresink fd={} mode=provide stream-properties=\"props,media.class=(string)Video/Source,node.name=(string){name},node.description=(string)Fixture\"",
            connection.as_raw_fd()
        ))
        .unwrap();
        let camera = Self {
            pipeline,
            _connection: connection,
        };
        camera.pipeline.set_state(gst::State::Playing).unwrap();
        let (result, state, _) = camera.pipeline.state(gst::ClockTime::from_seconds(5));
        result.unwrap();
        assert_eq!(state, gst::State::Playing);
        camera
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
