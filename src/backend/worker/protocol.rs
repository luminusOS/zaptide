//! Convert WhatsApp message payloads into UI-safe application content.

use std::collections::HashSet;

use super::{Content, LinkPreview, Media, first_link, media, non_empty};
use crate::model::unsupported as label;
use whatsapp_rust::prelude::wa;

/// Most buttons, list rows and characters per string kept from a sender, so
/// one crafted message cannot build thousands of widgets.
pub(super) const MAX_INTERACTIVE_ITEMS: usize = 100;
pub(super) const MAX_INTERACTIVE_BUTTONS: usize = 10;
pub(super) const MAX_INTERACTIVE_CHARS: usize = 1_000;

/// Maximum passes through the wrapper order, including repeated wrapper kinds.
pub(super) const MAX_WRAPPER_DEPTH: usize = 4;

/// The message a person sees after removing transport and display wrappers.
pub(super) fn base_message(message: &wa::Message) -> &wa::Message {
    peel_wrappers(message).0
}

/// The same body as [`base_message`], to change it inside its wrappers.
pub(super) fn base_message_mut(message: &mut wa::Message) -> &mut wa::Message {
    fn inner(message: &mut wa::Message, depth: usize) -> &mut wa::Message {
        macro_rules! peel {
            ($($field:ident),+ $(,)?) => {
                $(
                    if message
                        .$field
                        .as_option()
                        .is_some_and(|wrapper| wrapper.message.is_set())
                    {
                        let wrapper = message.$field.as_option_mut();
                        let wrapped = wrapper.and_then(|wrapper| wrapper.message.as_option_mut());
                        return inner(wrapped.expect("checked above"), depth - 1);
                    }
                )+
            };
        }
        if depth > 0 {
            peel!(
                device_sent_message,
                ephemeral_message,
                view_once_message,
                view_once_message_v2,
                view_once_message_v2_extension,
                document_with_caption_message,
                edited_message,
                group_mentioned_message,
                associated_child_message,
                spoiler_message,
                lottie_sticker_message,
                audio_sticker_message,
            );
        }
        message
    }
    // `peel_wrappers` takes several steps per pass, so allow for each of them.
    inner(message, MAX_WRAPPER_DEPTH * 8)
}

pub(super) fn hd_image_parent(message: &wa::Message) -> Option<&wa::MessageKey> {
    if message.associated_child_message.is_unset() || base_message(message).image_message.is_unset()
    {
        return None;
    }
    let association = message
        .message_context_info
        .as_option()?
        .message_association
        .as_option()?;
    if association.association_type
        != Some(wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD)
    {
        return None;
    }
    let key = association.parent_message_key.as_option()?;
    key.id.as_deref().filter(|id| !id.is_empty())?;
    Some(key)
}

fn peel_wrappers(message: &wa::Message) -> (&wa::Message, bool) {
    let mut current = message;
    let mut view_once = false;
    macro_rules! peel {
        ($field:ident, $view_once:expr) => {
            if let Some(inner) = current
                .$field
                .as_option()
                .and_then(|wrapper| wrapper.message.as_option())
            {
                current = inner;
                view_once |= $view_once;
            }
        };
    }
    for _ in 0..MAX_WRAPPER_DEPTH {
        let before = current;
        // Preserve the SDK's peeling order so the marker follows the same
        // wrapper path as the body and download keys.
        peel!(device_sent_message, false);
        peel!(ephemeral_message, false);
        peel!(view_once_message, true);
        peel!(view_once_message_v2, true);
        peel!(view_once_message_v2_extension, true);
        peel!(document_with_caption_message, false);
        peel!(edited_message, false);
        let inner = [
            &current.group_mentioned_message,
            &current.associated_child_message,
            &current.spoiler_message,
            &current.lottie_sticker_message,
            &current.audio_sticker_message,
        ]
        .into_iter()
        .find_map(|wrapper| wrapper.as_option()?.message.as_option());
        if let Some(inner) = inner {
            current = inner;
        }
        if std::ptr::eq(current, before) {
            break;
        }
    }
    (current, view_once)
}

/// Converts a protocol message to visible content, or `None` for internal traffic.
///
/// Pass the message as received so wrappers can mark the selected media.
pub(super) fn classify(message: &wa::Message) -> Option<Content> {
    let (base, view_once) = peel_wrappers(message);
    let extended = base.extended_text_message.as_option();
    let text = base
        .conversation
        .as_deref()
        .filter(|text| !text.is_empty())
        .or_else(|| extended.and_then(|message| message.text.as_deref()));
    if let Some(text) = text {
        let preview = extended.and_then(|extended| {
            let title = non_empty(&extended.title);
            let description = non_empty(&extended.description);
            let has_picture = extended
                .jpeg_thumbnail
                .as_ref()
                .is_some_and(|bytes| !bytes.is_empty());
            if title.is_none() && description.is_none() && !has_picture {
                return None;
            }
            let url = non_empty(&extended.matched_text)
                .and_then(|url| crate::safety::preview_url(&url))
                .or_else(|| first_link(text).and_then(|url| crate::safety::preview_url(&url)))?;
            Some(LinkPreview {
                url,
                title,
                description,
                thumbnail: None,
            })
        });
        return Some(Content::Text {
            text: text.to_owned(),
            preview,
        });
    }
    if let Some(image) = base.image_message.as_option() {
        return Some(Content::Image {
            caption: non_empty(&image.caption),
            media: Media {
                view_once: view_once || image.view_once == Some(true),
                ..media(
                    image.mimetype.as_ref(),
                    image.file_length,
                    image.width,
                    image.height,
                )
            },
        });
    }
    if let Some(video) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        return Some(Content::Video {
            caption: non_empty(&video.caption),
            media: Media {
                view_once: view_once || video.view_once == Some(true),
                ..media(
                    video.mimetype.as_ref(),
                    video.file_length,
                    video.width,
                    video.height,
                )
            },
            seconds: video.seconds,
            gif: video.gif_playback.unwrap_or(false),
        });
    }
    if let Some(audio) = base.audio_message.as_option() {
        return Some(Content::Audio {
            media: Media {
                view_once: view_once || audio.view_once == Some(true),
                ..media(audio.mimetype.as_ref(), audio.file_length, None, None)
            },
            seconds: audio.seconds,
            voice_note: audio.ptt.unwrap_or(false),
            waveform: audio.waveform.clone().unwrap_or_default(),
        });
    }
    if let Some(document) = base.document_message.as_option() {
        let file_name = non_empty(&document.file_name)
            .or_else(|| non_empty(&document.title))
            .unwrap_or_else(|| "Document".to_owned());
        return Some(Content::Document {
            media: media(document.mimetype.as_ref(), document.file_length, None, None),
            file_name,
            caption: non_empty(&document.caption),
            pages: document.page_count,
        });
    }
    if let Some(sticker) = base.sticker_message.as_option() {
        // Sound stickers carry a nested audio message (oneof `audio`,
        // field 26). The picture stays usable when the sound is missing.
        let audio = sticker
            .audio
            .as_ref()
            .and_then(|audio| match audio {
                wa::message::sticker_message::Audio::AudioMessage(audio) => Some(audio),
                _ => None,
            })
            .map(|audio| crate::model::StickerSound {
                media: media(audio.mimetype.as_ref(), audio.file_length, None, None),
                seconds: audio.seconds,
            });
        return Some(Content::Sticker {
            media: media(
                sticker.mimetype.as_ref(),
                sticker.file_length,
                sticker.width,
                sticker.height,
            ),
            animated: sticker.is_animated.unwrap_or(false)
                || sticker.mimetype.as_deref() == Some("application/was"),
            audio,
        });
    }
    if let Some(location) = base.location_message.as_option() {
        return Some(Content::Location {
            latitude: location.degrees_latitude.unwrap_or(0.0),
            longitude: location.degrees_longitude.unwrap_or(0.0),
            name: non_empty(&location.name),
            address: non_empty(&location.address),
        });
    }
    if let Some(live) = base.live_location_message.as_option() {
        return Some(Content::Location {
            latitude: live.degrees_latitude.unwrap_or(0.0),
            longitude: live.degrees_longitude.unwrap_or(0.0),
            name: Some("Live location".to_owned()),
            address: None,
        });
    }
    if let Some(contact) = base.contact_message.as_option() {
        return Some(Content::Contact {
            display_name: non_empty(&contact.display_name).unwrap_or_else(|| "Contact".to_owned()),
            vcard: contact.vcard.clone().unwrap_or_default(),
        });
    }
    if let Some(contacts) = base.contacts_array_message.as_option() {
        let count = contacts.contacts.len();
        return Some(Content::Contact {
            display_name: non_empty(&contacts.display_name)
                .unwrap_or_else(|| format!("{count} contacts")),
            vcard: contacts
                .contacts
                .iter()
                .filter_map(|contact| contact.vcard.clone())
                .collect::<Vec<_>>()
                .join("\n"),
        });
    }
    if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or(base.poll_creation_message_v2.as_option())
        .or(base.poll_creation_message_v3.as_option())
    {
        return Some(Content::Poll {
            question: non_empty(&poll.name).unwrap_or_else(|| "Poll".to_owned()),
            state: crate::model::PollState {
                selectable: poll.selectable_options_count.unwrap_or(0) as usize,
                quiz: poll.poll_type == Some(wa::message::PollType::QUIZ),
                ..Default::default()
            },
            options: poll
                .options
                .iter()
                .map(|option| option.option_name.clone().unwrap_or_default())
                .collect(),
        });
    }
    let unsupported = |what: &str| {
        Some(Content::Unsupported {
            what: what.to_owned(),
        })
    };
    if let Some(buttons) = base.buttons_message.as_option() {
        return buttons_content(buttons).or_else(|| unsupported(label::INTERACTIVE));
    }
    if let Some(list) = base.list_message.as_option() {
        return list_content(list).or_else(|| unsupported(label::LIST));
    }
    if let Some(response) = base.buttons_response_message.as_option() {
        use wa::message::buttons_response_message::Response;
        return Some(Content::text(match &response.response {
            Some(Response::SelectedDisplayText(text)) if !text.is_empty() => text.clone(),
            _ => "Button reply".to_owned(),
        }));
    }
    if let Some(response) = base.list_response_message.as_option() {
        return Some(Content::text(
            response
                .title
                .as_deref()
                .filter(|title| !title.is_empty())
                .unwrap_or("List reply"),
        ));
    }
    if base.album_message.is_set() {
        return None;
    }
    if base.group_invite_message.is_set() {
        return unsupported(label::GROUP_INVITE);
    }
    if base.event_message.is_set() {
        return unsupported(label::EVENT);
    }
    if base.sticker_pack_message.is_set() {
        return unsupported(label::STICKER_PACK);
    }
    if base.template_message.is_set() || base.interactive_message.is_set() {
        return template_content(base).or_else(|| unsupported(label::INTERACTIVE));
    }
    if base.interactive_response_message.is_set() || base.template_button_reply_message.is_set() {
        return unsupported(label::INTERACTIVE);
    }
    if base.product_message.is_set() || base.order_message.is_set() {
        return unsupported(label::PRODUCT);
    }
    if base.send_payment_message.is_set()
        || base.request_payment_message.is_set()
        || base.payment_invite_message.is_set()
        || base.invoice_message.is_set()
    {
        return unsupported(label::PAYMENT);
    }
    if base.call_log_messsage.is_set() || base.scheduled_call_creation_message.is_set() {
        return unsupported(label::CALL);
    }
    if base.lottie_sticker_message.is_set() {
        return unsupported(label::ANIMATED_STICKER);
    }
    if base.poll_update_message.is_set()
        || base.enc_reaction_message.is_set()
        || base.enc_comment_message.is_set()
        || base.enc_event_response_message.is_set()
        || base.keep_in_chat_message.is_set()
        || base.pin_in_chat_message.is_set()
        || base.sender_key_distribution_message.is_set()
        || base
            .fast_ratchet_key_sender_key_distribution_message
            .is_set()
        || base.sticker_sync_rmr_message.is_set()
        || base.message_context_info.is_set()
        || base.device_sent_message.is_set()
        || base.placeholder_message.is_set()
        || base.secret_encrypted_message.is_set()
        || base.message_history_bundle.is_set()
        || base.message_history_notice.is_set()
        || base.bot_invoke_message.is_set()
    {
        return None;
    }
    if *base == wa::Message::default() {
        return None;
    }
    unsupported(label::GENERIC)
}

fn interactive_text(text: &Option<String>) -> Option<String> {
    non_empty(text).map(|text| {
        if text.chars().count() <= MAX_INTERACTIVE_CHARS {
            return text;
        }
        let mut clipped: String = text.chars().take(MAX_INTERACTIVE_CHARS).collect();
        clipped.push('…');
        clipped
    })
}

/// Reply IDs are sent back unchanged, so reject oversized IDs rather than clip.
fn interactive_id(id: &Option<String>) -> Option<String> {
    non_empty(id).filter(|id| id.chars().count() <= 256)
}

/// Keep only answerable quick replies; return `None` when no text or buttons remain.
fn buttons_content(message: &wa::message::ButtonsMessage) -> Option<Content> {
    use wa::message::buttons_message::button::Type;
    let mut text = interactive_text(&message.content_text);
    if text.is_none()
        && let Some(wa::message::buttons_message::Header::Text(header)) = &message.header
    {
        text = interactive_text(&Some(header.clone()));
    }
    let mut seen = HashSet::new();
    let buttons: Vec<_> = message
        .buttons
        .iter()
        .filter(|button| {
            // Native-flow buttons cannot be answered with a button reply.
            button.r#type != Some(Type::NATIVE_FLOW) && !button.native_flow_info.is_set()
        })
        .filter_map(|button| {
            // A repeated id could not say which button was chosen.
            let id = interactive_id(&button.button_id).filter(|id| seen.insert(id.clone()))?;
            let label = button
                .button_text
                .as_option()
                .and_then(|text| interactive_text(&text.display_text))?;
            Some(crate::model::QuickReply { id, label })
        })
        .take(MAX_INTERACTIVE_BUTTONS)
        .collect();
    (text.is_some() || !buttons.is_empty()).then(|| Content::Buttons {
        text: text.unwrap_or_default(),
        footer: interactive_text(&message.footer_text),
        buttons,
        answered: None,
    })
}

/// Body text and web-address buttons of a business template or native-flow
/// message. Other button kinds cannot be answered from here and are dropped.
fn template_content(base: &wa::Message) -> Option<Content> {
    use wa::message::template_message::Format;
    let Some(template) = base.template_message.as_option() else {
        return base.interactive_message.as_option().and_then(flow_content);
    };
    let hydrated = template
        .hydrated_template
        .as_option()
        .or(match &template.format {
            Some(Format::HydratedFourRowTemplate(hydrated)) => Some(&**hydrated),
            _ => None,
        });
    if let Some(hydrated) = hydrated {
        return hydrated_content(hydrated);
    }
    match &template.format {
        Some(Format::InteractiveMessageTemplate(flow)) => flow_content(flow),
        _ => None,
    }
}

fn template_link(label: Option<String>, url: &str) -> Option<crate::model::TemplateLink> {
    Some(crate::model::TemplateLink {
        label: label?,
        url: crate::safety::preview_url(url)?,
    })
}

fn template(
    text: Option<String>,
    footer: Option<String>,
    links: Vec<crate::model::TemplateLink>,
) -> Option<Content> {
    (text.is_some() || !links.is_empty()).then(|| Content::Template {
        text: text.unwrap_or_default(),
        footer,
        links,
    })
}

fn hydrated_content(
    message: &wa::message::template_message::HydratedFourRowTemplate,
) -> Option<Content> {
    use wa::hydrated_template_button::HydratedButton;
    let links = message
        .hydrated_buttons
        .iter()
        .filter_map(|button| match &button.hydrated_button {
            Some(HydratedButton::UrlButton(button)) => template_link(
                interactive_text(&button.display_text),
                button.url.as_deref()?,
            ),
            _ => None,
        })
        .take(MAX_INTERACTIVE_BUTTONS)
        .collect();
    template(
        interactive_text(&message.hydrated_content_text),
        interactive_text(&message.hydrated_footer_text),
        links,
    )
}

fn flow_content(message: &wa::message::InteractiveMessage) -> Option<Content> {
    use wa::message::interactive_message::InteractiveMessage as Kind;
    let links = match &message.interactive_message {
        Some(Kind::NativeFlowMessage(flow)) => flow
            .buttons
            .iter()
            .filter(|button| button.name.as_deref() == Some("cta_url"))
            .filter_map(|button| {
                let params: serde_json::Value =
                    serde_json::from_str(button.button_params_json.as_deref()?).ok()?;
                let label = params["display_text"].as_str().map(str::to_owned);
                template_link(interactive_text(&label), params["url"].as_str()?)
            })
            .take(MAX_INTERACTIVE_BUTTONS)
            .collect(),
        _ => Vec::new(),
    };
    template(
        message
            .body
            .as_option()
            .and_then(|body| interactive_text(&body.text)),
        message
            .footer
            .as_option()
            .and_then(|footer| interactive_text(&footer.text)),
        links,
    )
}

fn list_content(message: &wa::message::ListMessage) -> Option<Content> {
    use wa::message::list_message::ListType;
    // Product lists do not have a supported row-answer protocol.
    if message.list_type == Some(ListType::PRODUCT_LIST) || message.product_list_info.is_set() {
        return None;
    }
    let mut budget = MAX_INTERACTIVE_ITEMS;
    let mut seen = HashSet::new();
    let sections: Vec<_> = message
        .sections
        .iter()
        .filter_map(|section| {
            let rows: Vec<_> = section
                .rows
                .iter()
                .filter_map(|row| {
                    Some(crate::model::ListRow {
                        // A repeated id could not say which row was chosen.
                        id: interactive_id(&row.row_id).filter(|id| seen.insert(id.clone()))?,
                        title: interactive_text(&row.title)?,
                        description: interactive_text(&row.description),
                    })
                })
                .take(budget)
                .collect();
            budget -= rows.len();
            (!rows.is_empty()).then(|| crate::model::ListSection {
                title: interactive_text(&section.title),
                rows,
            })
        })
        .collect();
    (!sections.is_empty()).then(|| Content::List {
        title: interactive_text(&message.title).unwrap_or_default(),
        description: interactive_text(&message.description),
        button: interactive_text(&message.button_text).unwrap_or_default(),
        footer: interactive_text(&message.footer_text),
        sections,
        answered: None,
    })
}
