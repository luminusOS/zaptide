use super::worker;
use super::*;
use crate::model::unsupported;
use protocol::MAX_WRAPPER_DEPTH;
use whatsapp_rust::prelude::MessageField;

type Wrap = fn(wa::Message) -> wa::Message;

fn future_proof(inner: wa::Message) -> wa::message::FutureProofMessage {
    from_default!(wa::message::FutureProofMessage {
        message: MessageField::some(inner),
    })
}

fn group_mentioned(inner: wa::Message) -> wa::Message {
    from_default!(wa::Message {
        group_mentioned_message: MessageField::some(future_proof(inner)),
    })
}

fn associated_child(inner: wa::Message) -> wa::Message {
    from_default!(wa::Message {
        associated_child_message: MessageField::some(future_proof(inner)),
    })
}

fn spoiler(inner: wa::Message) -> wa::Message {
    from_default!(wa::Message {
        spoiler_message: MessageField::some(future_proof(inner)),
    })
}

fn image() -> wa::Message {
    from_default!(wa::Message {
        image_message: MessageField::some(from_default!(wa::message::ImageMessage {
            caption: Some("synthetic caption".into()),
            mimetype: Some("image/jpeg".into()),
            file_length: Some(10),
        })),
    })
}

fn sticker() -> wa::Message {
    from_default!(wa::Message {
        sticker_message: MessageField::some(from_default!(wa::message::StickerMessage {
            mimetype: Some("image/webp".into()),
            file_length: Some(10),
        })),
    })
}

fn lottie_sticker() -> wa::Message {
    from_default!(wa::Message {
        lottie_sticker_message: MessageField::some(future_proof(from_default!(wa::Message {
            sticker_message: MessageField::some(from_default!(wa::message::StickerMessage {
                mimetype: Some("application/was".into()),
            })),
        }))),
    })
}

#[test]
fn wrapped_messages_show_their_inner_content() {
    let wrappers: [(&str, Wrap); 3] = [
        ("group mention", group_mentioned),
        ("associated child", associated_child),
        ("spoiler", spoiler),
    ];
    for (name, wrap) in wrappers {
        assert_eq!(
            classify(&wrap(wa::Message::text("synthetic text"))),
            Some(Content::text("synthetic text")),
            "{name} around text"
        );
        assert!(
            matches!(
                classify(&wrap(image())),
                Some(Content::Image { caption: Some(caption), .. }) if caption == "synthetic caption"
            ),
            "{name} around an image"
        );
        assert!(
            matches!(
                classify(&wrap(sticker())),
                Some(Content::Sticker {
                    animated: false,
                    ..
                })
            ),
            "{name} around a sticker"
        );
    }
}

#[test]
fn wrappers_nest_inside_the_transport_wrappers() {
    let ephemeral = from_default!(wa::Message {
        ephemeral_message: MessageField::some(future_proof(group_mentioned(sticker()))),
    });
    assert!(matches!(
        classify(&ephemeral),
        Some(Content::Sticker { .. })
    ));
    let edited = from_default!(wa::Message {
        edited_message: MessageField::some(future_proof(spoiler(wa::Message::text("again")))),
    });
    assert_eq!(classify(&edited), Some(Content::text("again")));
}

fn nested(layers: usize) -> wa::Message {
    let mut message = wa::Message::text("synthetic text");
    for _ in 0..layers {
        message = group_mentioned(message);
    }
    message
}

#[test]
fn wrapper_chains_stop_at_the_depth_limit() {
    assert_eq!(
        classify(&nested(MAX_WRAPPER_DEPTH)),
        Some(Content::text("synthetic text"))
    );
    for layers in [MAX_WRAPPER_DEPTH + 1, MAX_WRAPPER_DEPTH * 8] {
        assert_eq!(
            classify(&nested(layers)),
            Some(Content::Unsupported {
                what: unsupported::GENERIC.into()
            })
        );
    }
}

#[test]
fn a_wrapper_around_nothing_is_internal_traffic() {
    assert_eq!(classify(&group_mentioned(wa::Message::default())), None);
}

#[test]
fn lottie_stickers_are_downloadable_animated_stickers() {
    let content = classify(&lottie_sticker()).expect("labelled content");
    assert!(matches!(content, Content::Sticker { animated: true, .. }));
    assert_eq!(content.media().unwrap().mime, "application/was");
}

fn sound_sticker() -> wa::Message {
    let mut sticker = wa::message::StickerMessage::default();
    sticker.mimetype = Some("image/webp".into());
    sticker.file_length = Some(10);
    sticker.width = Some(512);
    sticker.height = Some(512);
    let mut audio = wa::message::AudioMessage::default();
    audio.mimetype = Some("audio/ogg".into());
    audio.file_length = Some(100);
    audio.seconds = Some(2);
    sticker.audio = Some(
        wa::message::sticker_message::Audio::AudioMessage(Box::new(audio)),
    );
    from_default!(wa::Message {
        sticker_message: MessageField::some(sticker),
    })
}

fn audio_wrapped_sticker() -> wa::Message {
    from_default!(wa::Message {
        audio_sticker_message: MessageField::some(future_proof(sound_sticker())),
    })
}

#[test]
fn sound_stickers_keep_their_nested_audio() {
    let content = classify(&sound_sticker()).expect("labelled content");
    let Content::Sticker { audio: Some(sound), .. } = &content else {
        panic!("sound sticker keeps audio");
    };
    assert_eq!(sound.media.mime, "audio/ogg");
    assert_eq!(sound.seconds, Some(2));
    assert!(content.sticker_audio().is_some());
}

#[test]
fn audio_wrapped_stickers_peel_to_sound_stickers() {
    let content = classify(&audio_wrapped_sticker()).expect("labelled content");
    assert!(matches!(
        content,
        Content::Sticker { audio: Some(_), .. }
    ));
}

#[test]
fn archived_lottie_stickers_are_recovered_from_raw_messages() {
    let (mut worker, _, _, _) = worker();
    let chat = "fixture@s.whatsapp.net";
    worker.archive.ensure_chat(chat, "Fixture").unwrap();
    let mut row = crate::archive::tests::message(chat, "LOTTIE", 10, false);
    row.content = Content::Unsupported {
        what: unsupported::ANIMATED_STICKER.into(),
    };
    worker
        .archive
        .insert_message(&row, Some(&lottie_sticker().encode_to_vec()))
        .unwrap();
    worker.archive.set_meta("derived", "6").unwrap();
    worker.backfill();
    assert!(matches!(
        stored(&worker, chat, "LOTTIE").content,
        Content::Sticker { animated: true, .. }
    ));
}

#[test]
fn a_quote_without_readable_content_still_has_a_summary() {
    let (worker, _events, _commands, _runtime) = worker();
    let quoting = |quoted: Option<wa::Message>| {
        from_default!(wa::Message {
            extended_text_message: MessageField::some(from_default!(
                wa::message::ExtendedTextMessage {
                    text: Some("synthetic reply".into()),
                    context_info: MessageField::some(from_default!(wa::ContextInfo {
                        stanza_id: Some("QUOTED".into()),
                        participant: Some("fixture@s.whatsapp.net".into()),
                        quoted_message: quoted.map_or_else(MessageField::none, MessageField::some),
                    })),
                }
            )),
        })
    };
    let summary = |quoted| worker.quoted_of(&quoting(quoted)).expect("quote").summary;
    assert_eq!(summary(Some(wa::Message::default())), "Message");
    assert_eq!(summary(None), "Message");
    assert_eq!(summary(Some(group_mentioned(sticker()))), "Sticker");
    assert_eq!(summary(Some(lottie_sticker())), "Sticker");
}
