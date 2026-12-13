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
    sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
        audio,
    )));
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
    let Content::Sticker {
        audio: Some(sound), ..
    } = &content
    else {
        panic!("sound sticker keeps audio");
    };
    assert_eq!(sound.media.mime, "audio/ogg");
    assert_eq!(sound.seconds, Some(2));
    assert!(content.sticker_audio().is_some());
}

#[test]
fn audio_wrapped_stickers_peel_to_sound_stickers() {
    let content = classify(&audio_wrapped_sticker()).expect("labelled content");
    assert!(matches!(content, Content::Sticker { audio: Some(_), .. }));
}

#[test]
fn live_audio_wrapped_sticker_is_archived_and_emitted() {
    let (mut worker, events, _, _) = worker();
    let info = group_message_id_info("111@s.whatsapp.net");
    let wire = audio_wrapped_sticker().encode_to_vec();
    let received = wa::Message::decode_from_slice(&wire).expect("decodes wire message");
    worker.ingest(&Arc::new(received), &info);
    let row = stored(&worker, "123-456@g.us", "collision");
    assert!(matches!(
        row.content,
        Content::Sticker { audio: Some(_), .. }
    ));
    assert!(events.try_iter().any(|event| matches!(
        event,
        Event::Messages { messages, .. }
            if messages.iter().any(|row| matches!(row.content, Content::Sticker { audio: Some(_), .. }))
    )));
}

#[test]
fn history_audio_wrapped_sticker_is_archived() {
    let (mut worker, _, _, _) = worker();
    let chat = "123-456@g.us";
    let entry = from_default!(wa::HistorySyncMsg {
        message: MessageField::some(from_default!(wa::WebMessageInfo {
            key: MessageField::some(from_default!(wa::MessageKey {
                id: Some("sound".into()),
                remote_jid: Some(chat.into()),
                participant: Some("111@s.whatsapp.net".into()),
            })),
            message: MessageField::some(audio_wrapped_sticker()),
        })),
    });
    let parsed = parse_conversation(from_default!(wa::Conversation {
        id: chat.into(),
        messages: vec![entry],
    }));
    let (_, committed) = worker.apply_history(
        ParsedHistory {
            chats: vec![parsed],
            push_names: Vec::new(),
            lids: Vec::new(),
            stickers: Vec::new(),
            favorite_stickers: Vec::new(),
        },
        false,
    );
    assert!(committed);
    assert!(matches!(
        stored(&worker, chat, "sound").content,
        Content::Sticker { audio: Some(_), .. }
    ));
}

#[test]
fn old_unsupported_sound_sticker_is_recovered_from_raw() {
    let (mut worker, _, _, _) = worker();
    let chat = "fixture@s.whatsapp.net";
    worker.archive.ensure_chat(chat, "Fixture").unwrap();
    let mut row = crate::archive::tests::message(chat, "SOUND", 10, false);
    row.content = Content::Unsupported {
        what: unsupported::GENERIC.into(),
    };
    worker
        .archive
        .insert_message(&row, Some(&audio_wrapped_sticker().encode_to_vec()))
        .unwrap();
    worker.archive.set_meta("derived", "9").unwrap();
    worker.backfill();
    assert!(matches!(
        stored(&worker, chat, "SOUND").content,
        Content::Sticker { audio: Some(_), .. }
    ));
}

#[test]
fn linked_hd_image_is_shown_once_without_discarding_archived_messages() {
    let (mut worker, events, _, _) = worker();
    let mut parent = group_message_id_info("111@s.whatsapp.net");
    parent.id = "parent".into();
    let mut child = parent.clone();
    child.id = "child".into();
    let mut hd = associated_child(image());
    let association = hd
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    association.association_type =
        Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD);
    association.parent_message_key.get_or_insert_default().id = Some("parent".into());
    worker.ingest(&Arc::new(image()), &parent);
    worker.ingest(&Arc::new(hd), &child);
    let rows = worker.archive.messages("123-456@g.us", None, 10).unwrap();
    assert_eq!(rows.len(), 2);
    while events.try_recv().is_ok() {}
    worker.send_page(&"123-456@g.us".into(), None, Some(1));
    let shown = events
        .try_iter()
        .find_map(|event| match event {
            Event::Messages { messages, .. } => Some(messages),
            _ => None,
        })
        .expect("page emitted");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].id, "parent");
}

#[test]
fn unrelated_photos_remain_visible() {
    let (mut worker, events, _, _) = worker();
    let mut first = group_message_id_info("111@s.whatsapp.net");
    first.id = "first".into();
    let mut second = first.clone();
    second.id = "second".into();
    worker.ingest(&Arc::new(image()), &first);
    worker.ingest(&Arc::new(image()), &second);
    while events.try_recv().is_ok() {}
    worker.send_page(&"123-456@g.us".into(), None, Some(1));
    let shown = events
        .try_iter()
        .find_map(|event| match event {
            Event::Messages { messages, .. } => Some(messages),
            _ => None,
        })
        .expect("page emitted");
    assert_eq!(shown.len(), 2);
}

#[test]
fn hd_image_without_parent_remains_visible() {
    let (mut worker, events, _, _) = worker();
    let mut info = group_message_id_info("111@s.whatsapp.net");
    info.id = "child".into();
    let mut hd = associated_child(image());
    let association = hd
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    association.association_type =
        Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD);
    association.parent_message_key.get_or_insert_default().id = Some("missing".into());
    worker.ingest(&Arc::new(hd), &info);
    while events.try_recv().is_ok() {}
    worker.send_page(&"123-456@g.us".into(), None, Some(1));
    let shown = events
        .try_iter()
        .find_map(|event| match event {
            Event::Messages { messages, .. } => Some(messages),
            _ => None,
        })
        .expect("page emitted");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].id, "child");
}

#[test]
fn linked_images_across_history_pages_are_shown_once() {
    let (mut worker, events, _, _) = worker();
    let chat = "123-456@g.us".to_owned();
    let mut info = group_message_id_info("111@s.whatsapp.net");
    info.id = "parent".into();
    worker.ingest(&Arc::new(image()), &info);
    for index in 0..PAGE {
        info.id = format!("filler-{index}").into();
        worker.ingest(
            &Arc::new(from_default!(wa::Message {
                conversation: Some("fixture".into()),
            })),
            &info,
        );
    }
    info.id = "child".into();
    let mut hd = associated_child(image());
    let association = hd
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    association.association_type =
        Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD);
    association.parent_message_key.get_or_insert_default().id = Some("parent".into());
    worker.ingest(&Arc::new(hd), &info);
    while events.try_recv().is_ok() {}
    worker.send_page(&chat, None, Some(1));
    let first = events
        .try_iter()
        .find_map(|event| match event {
            Event::Messages { messages, .. } => Some(messages),
            _ => None,
        })
        .unwrap();
    let oldest = first.first().unwrap();
    worker.send_page(&chat, Some((oldest.timestamp, oldest.id.clone())), Some(2));
    let second = events
        .try_iter()
        .find_map(|event| match event {
            Event::Messages { messages, .. } => Some(messages),
            _ => None,
        })
        .unwrap();
    let images: Vec<_> = first
        .iter()
        .chain(second.iter())
        .filter(|message| matches!(message.content, Content::Image { .. }))
        .collect();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].id, "parent");
}

#[test]
fn a_late_standard_image_replaces_the_hd_copy_without_notifying() {
    let (mut worker, events, _, _) = worker();
    let mut info = group_message_id_info("111@s.whatsapp.net");
    info.id = "child".into();
    let mut hd = associated_child(image());
    let association = hd
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    association.association_type =
        Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD);
    association.parent_message_key.get_or_insert_default().id = Some("parent".into());
    worker.ingest(&Arc::new(hd), &info);
    while events.try_recv().is_ok() {}
    info.id = "parent".into();
    worker.ingest(&Arc::new(image()), &info);
    let events: Vec<_> = events.try_iter().collect();
    assert!(events.iter().any(|event| matches!(
        event, Event::MessageDeleted { id, .. } if id == "child"
    )));
    assert!(events.iter().any(|event| matches!(
        event, Event::Messages { messages, .. } if messages.iter().any(|row| row.id == "parent")
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Incoming { .. }))
    );
}

#[test]
fn a_late_hd_image_only_adds_to_the_standard_photo() {
    let (mut worker, events, _, _) = worker();
    let chat = "123-456@g.us";
    let mut info = group_message_id_info("111@s.whatsapp.net");
    info.id = "parent".into();
    worker.ingest(&Arc::new(image()), &info);
    let unread = worker.archive.chat(chat).unwrap().unwrap().unread;
    while events.try_recv().is_ok() {}
    info.id = "child".into();
    let mut hd = associated_child(image());
    let association = hd
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    association.association_type =
        Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD);
    association.parent_message_key.get_or_insert_default().id = Some("parent".into());
    worker.ingest(&Arc::new(hd), &info);
    let events: Vec<_> = events.try_iter().collect();
    assert!(events.iter().any(|event| matches!(
        event,
        Event::HdCopy { message, copy, .. }
            if message == "parent" && copy.id == "child" && !copy.downloaded
    )));
    assert!(events.iter().any(|event| matches!(
        event, Event::HdArrived { id, .. } if id == "child"
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::MessageDeleted { .. } | Event::Messages { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Incoming { .. }))
    );
    assert_eq!(worker.archive.chat(chat).unwrap().unwrap().unread, unread);
}

#[test]
fn old_archived_hd_pair_is_indexed_by_backfill() {
    let (mut worker, events, _, _) = worker();
    let chat = "123-456@g.us".to_owned();
    let mut info = group_message_id_info("111@s.whatsapp.net");
    info.id = "parent".into();
    worker.ingest(&Arc::new(image()), &info);
    info.id = "child".into();
    let mut hd = associated_child(image());
    let association = hd
        .message_context_info
        .get_or_insert_default()
        .message_association
        .get_or_insert_default();
    association.association_type =
        Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD);
    association.parent_message_key.get_or_insert_default().id = Some("parent".into());
    worker.ingest(&Arc::new(hd), &info);
    worker
        .archive
        .execute_batch_for_test("UPDATE messages SET hd_image_parent = NULL")
        .unwrap();
    worker.archive.set_meta("derived", "10").unwrap();
    while events.try_recv().is_ok() {}
    worker.backfill();
    assert!(
        events
            .try_iter()
            .any(|event| matches!(event, Event::RefreshTranscript))
    );
    worker.send_page(&chat, None, Some(1));
    let shown = events
        .try_iter()
        .find_map(|event| match event {
            Event::Messages { messages, .. } => Some(messages),
            _ => None,
        })
        .unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].id, "parent");
    assert!(worker.archive.delete_message(&chat, "parent").unwrap());
    assert!(worker.archive.message(&chat, "child").unwrap().is_none());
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
