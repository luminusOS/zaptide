//! Toolkit-neutral projection for sticker sound buttons.
//!
//! Stickers with sound show their picture silently and play the nested audio
//! only when the floating button is pressed, following the no-autoplay rule.

use crate::audio::{State, Status};
use crate::model::{MediaState, Message};

/// What the floating sound button should show.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StickerSoundControl {
    /// No sound file yet; pressing fetches it.
    Download,
    /// A download or the player is starting.
    Loading,
    /// Sound is ready; pressing starts it muted -> audible.
    Play,
    /// Sound is playing; pressing pauses it.
    Pause,
}

/// Data needed to render one sticker sound button.
#[derive(Clone, Debug, PartialEq)]
pub struct StickerSoundState {
    pub control: StickerSoundControl,
    pub chat: String,
    pub message: String,
    pub path: Option<std::path::PathBuf>,
    pub seconds: Option<u32>,
}

impl StickerSoundState {
    /// Whether the button has a local file it could play.
    pub fn playable(&self) -> bool {
        self.path.as_ref().is_some_and(|path| path.is_file())
    }
}

/// Projects sticker sound state from a message and its playback status.
pub fn project(message: &Message, playback: Status) -> Option<StickerSoundState> {
    let sound = message.content.sticker_audio()?;
    let mut projected = StickerSoundState {
        control: StickerSoundControl::Download,
        chat: message.chat.clone(),
        message: message.id.clone(),
        path: sound.media.path.clone(),
        seconds: sound.seconds,
    };
    projected.control = match (
        projected.playable(),
        sound.media.state.clone(),
        playback.state,
    ) {
        (false, MediaState::Downloading, _) | (_, _, State::Loading) => {
            StickerSoundControl::Loading
        }
        (false, _, _) => StickerSoundControl::Download,
        (true, _, State::Playing) => StickerSoundControl::Pause,
        (true, _, _) => StickerSoundControl::Play,
    };
    Some(projected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Content, Media, StickerSound};
    use std::time::Duration;

    fn message_with_sound(path: Option<&str>, state: MediaState) -> Message {
        let mut message = crate::archive::tests::message("chat", "sticker", 100, false);
        message.content = Content::Sticker {
            media: Media {
                mime: "image/webp".into(),
                size: 10,
                width: Some(2),
                height: Some(2),
                path: Some(std::path::PathBuf::from("/tmp/sticker.webp")),
                state: MediaState::Idle,
                view_once: false,
            },
            animated: true,
            audio: Some(StickerSound {
                media: Media {
                    mime: "audio/ogg".into(),
                    size: 100,
                    width: None,
                    height: None,
                    path: path.map(std::path::PathBuf::from),
                    state,
                    view_once: false,
                },
                seconds: Some(2),
            }),
        };
        message
    }

    fn status(state: State) -> Status {
        Status {
            state,
            position: Duration::ZERO,
            total: Duration::ZERO,
            pending_seek: None,
        }
    }

    #[test]
    fn missing_sound_projects_download() {
        let state = project(
            &message_with_sound(None, MediaState::Idle),
            status(State::Idle),
        )
        .expect("has sound");
        assert_eq!(state.control, StickerSoundControl::Download);
        assert!(!state.playable());
    }

    #[test]
    fn ready_sound_projects_play_and_playing_projects_pause() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"synthetic").unwrap();
        let path = file.path().to_str().unwrap().to_owned();
        let idle = project(
            &message_with_sound(Some(&path), MediaState::Idle),
            status(State::Idle),
        )
        .expect("has sound");
        assert_eq!(idle.control, StickerSoundControl::Play);
        assert!(idle.playable());
        let playing = project(
            &message_with_sound(Some(&path), MediaState::Idle),
            status(State::Playing),
        )
        .expect("has sound");
        assert_eq!(playing.control, StickerSoundControl::Pause);
    }

    #[test]
    fn sticker_without_sound_projects_nothing() {
        let mut message = crate::archive::tests::message("chat", "plain", 100, false);
        message.content = Content::Sticker {
            media: Media {
                mime: "image/webp".into(),
                size: 10,
                width: None,
                height: None,
                path: None,
                state: MediaState::Idle,
                view_once: false,
            },
            animated: false,
            audio: None,
        };
        assert!(project(&message, status(State::Idle)).is_none());
    }
}
