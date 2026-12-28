// GNOME desktop client: GTK4, libadwaita, D-Bus, GStreamer, and the
// Secret Service keyring are assumed throughout.
#[cfg(not(target_os = "linux"))]
compile_error!("ZapTide supports Linux only.");

/// Builds a value of a `#[non_exhaustive]` type, such as a protobuf message or a
/// whatsapp-rust options struct, from its `Default` and the given fields.
/// Struct expressions cannot name such types outside their crate. Unlike a
/// struct expression, an omitted field silently keeps its default.
macro_rules! from_default {
    (@value $field:ident $value:expr) => {
        $value
    };
    (@value $field:ident) => {
        $field
    };
    ($type:path { $($field:ident $(: $value:expr)?),* $(,)? }) => {{
        let mut value = <$type>::default();
        $(value.$field = from_default!(@value $field $($value)?);)*
        value
    }};
}

pub(crate) mod account;
pub mod application;
pub(crate) mod archive;
pub mod audio;
pub mod backend;
pub mod calls;
pub(crate) mod color;
pub(crate) mod contact_cards;
pub(crate) mod countries;
pub(crate) mod event_drain;
pub(crate) mod glib_notifier;
pub mod i18n;
pub(crate) mod link_preview;
pub mod logging;
pub(crate) mod media_metadata;
pub(crate) mod media_retention;
pub(crate) mod message_window;
pub(crate) mod model;
#[cfg(feature = "benchmarks")]
#[doc(hidden)]
pub mod benchmark {
    pub use crate::archive::{Archive, PollVote};
    pub use crate::color::Color;
    pub use crate::contact_cards::{MAX_CONTACTS as MAX_VCARD_CONTACTS, parse as parse_vcards};
    pub use crate::countries::{
        COUNTRIES, from_locale as country_from_locale, international as country_international,
    };
    pub use crate::link_preview::{
        link_ranges as link_preview_ranges, parse as parse_link_preview,
    };
    pub use crate::media_metadata::scrub as scrub_media_metadata;
    pub use crate::message_window::{ACTIVE_MESSAGE_LIMIT, trim_message_window};
    pub use crate::model::{
        CallOutcome, ChannelInfo, ChannelRole, Chat, ChatKind, Content, Delivery, LastMessage,
        ListRow, ListSection, Media, MediaState, MentionRef, Message, PollState, QuickReply,
        Quoted, Reaction, SystemEvent, TemplateLink,
        batch_chat_results::{
            BatchChatResults, Operation as BatchOperation, Outcome as BatchOutcome,
        },
        list_members::ListMembers,
        list_name::{ListNameProblem, problem as list_name_problem},
    };
    pub use crate::native_composer::{
        MentionCandidate, NativeComposerState, active_mention_query, encode_mentions,
    };
    pub use crate::native_theme::css_for_palette;
    pub use crate::native_transcript::{TranscriptRow, copied_text};
    pub use crate::safety::{
        BlockRanges, FormattingKind, FormattingSpan, LinkActivation, MentionLabel, block_ranges,
        display_mentions, formatting_spans, link_activation, linkify_markup_with_mentions,
    };
    pub use crate::theme::custom::parse_palette;
    pub use crate::util::{clock, copy_stamp, phone, same_day};
}
pub(crate) mod native_actions;
pub(crate) mod native_attachments;
pub(crate) mod native_background;
pub mod native_chat_list;
pub(crate) mod native_composer;
pub(crate) mod native_emoji;
pub mod native_media;
pub(crate) mod native_media_widgets;
pub(crate) mod native_notifications;
pub(crate) mod native_popover;
pub mod native_portals;
pub mod native_preferences;
pub(crate) mod native_sticker_sound;
pub(crate) mod native_theme;
pub(crate) mod native_transcript;
pub(crate) mod native_tray;
pub(crate) mod native_voice;
pub(crate) mod notification_sound;
pub(crate) mod notifier;
pub mod paths;
pub(crate) mod portal;
pub(crate) mod safety;
pub mod services;
pub mod settings;
mod shared_resource;
pub(crate) mod theme;
pub(crate) mod util;
pub(crate) mod video_probe;
pub(crate) mod video_transcode;
pub mod voice;

#[cfg(test)]
fn wayland_input(args: &[&str]) {
    let status = std::process::Command::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/.github/tests/wayland-input.py"
    ))
    .args(args)
    .status()
    .expect("send input to the private compositor");
    assert!(status.success(), "Wayland input failed: {args:?}");
}
