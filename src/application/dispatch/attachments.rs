use super::*;
use crate::i18n::gettext;

pub(super) fn attach_dropped(
    application: &mut NativeApplication,
    sender: &ComponentSender<NativeApplication>,
    paths: Vec<std::path::PathBuf>,
) {
    let Some(chat) = application
        .open_chat
        .active_chat
        .clone()
        .filter(|_| application.can_attach())
    else {
        application.status = gettext("Choose a writable chat before attaching files");
        return;
    };
    if paths.is_empty() {
        return;
    }
    if application.pending_clipboard_images.contains_key(&chat) {
        application.status = gettext("Clear the staged clipboard image before adding files");
        return;
    }
    application
        .composer
        .stage_attachment_caption(&chat, application.draft.clone());
    for path in &paths {
        application
            .document_attachments
            .remove(&(chat.clone(), path.clone()));
    }
    warn_oversized_videos(application, &paths, false);
    for path in &paths {
        if gtk::gio::content_type_guess(Some(path), None)
            .0
            .starts_with("video/")
        {
            super::media_editor::probe_staged_video(
                application,
                sender,
                chat.clone(),
                path.clone(),
            );
        }
    }
    application
        .pending_attachments
        .entry(chat)
        .or_default()
        .extend(paths);
    application.status = attachment_summary(
        &application.pending_attachment_names(),
        application.pending_attachment_count(),
    );
    application.composer_view.model().focus_text_view();
}

pub(super) fn pick_attachments(
    application: &mut NativeApplication,
    gallery: bool,
    sender: &ComponentSender<NativeApplication>,
) {
    let Some(chat) = application
        .open_chat
        .active_chat
        .clone()
        .filter(|_| application.can_attach())
    else {
        return;
    };
    if !application.portal_requests.borrow().is_empty() {
        application.status = gettext("Finish the active portal action first");
        return;
    }
    if application.pending_clipboard_images.contains_key(&chat) {
        application.status = gettext("Clear the staged clipboard image before adding files");
        return;
    }
    let input = sender.clone();
    let requests = application.portal_requests.clone();
    let request_id = std::rc::Rc::new(std::cell::Cell::new(None));
    let callback_request_id = request_id.clone();
    let (title, filter) = if gallery {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("Photos and videos")));
        filter.add_mime_type("image/*");
        filter.add_mime_type("video/*");
        (gettext("Gallery"), Some(filter))
    } else {
        (gettext("Send files as documents"), None)
    };
    let request = application.portals.open_files(
        Some(&application.window),
        &title,
        filter.as_ref(),
        move |result| {
            if let Some(id) = callback_request_id.get() {
                requests.borrow_mut().remove(&id);
            }
            let paths = result
                .unwrap_or_default()
                .into_iter()
                .filter_map(|file| file.path())
                .collect();
            input.input(Input::AttachmentsPicked {
                chat,
                paths,
                documents: !gallery,
            });
        },
    );
    if let Some(id) = request {
        request_id.set(Some(id));
        application.portal_requests.borrow_mut().insert(id);
    }
}

pub(super) fn attachments_picked(
    application: &mut NativeApplication,
    sender: &ComponentSender<NativeApplication>,
    chat: String,
    paths: Vec<std::path::PathBuf>,
    documents: bool,
) {
    let chat = application.composer.resolve_chat(&chat).to_owned();
    if paths.is_empty() {
        return;
    }
    if application.pending_clipboard_images.contains_key(&chat) {
        application.status = gettext("Clear the staged clipboard image before adding files");
        return;
    }
    application
        .composer
        .stage_attachment_caption(&chat, application.composer.draft(&chat).to_owned());
    for path in &paths {
        let key = (chat.clone(), path.clone());
        if documents {
            application.document_attachments.insert(key);
        } else {
            application.document_attachments.remove(&key);
        }
    }
    warn_oversized_videos(application, &paths, documents);
    if !documents {
        for path in &paths {
            if gtk::gio::content_type_guess(Some(path), None)
                .0
                .starts_with("video/")
            {
                super::media_editor::probe_staged_video(
                    application,
                    sender,
                    chat.clone(),
                    path.clone(),
                );
            }
        }
    }
    application
        .pending_attachments
        .entry(chat)
        .or_default()
        .extend(paths);
    application.composer_view.model().focus_text_view();
}

/// Toasts once per staged video over the warning size, through the same
/// toast the rest of the app uses. Documents are exempt: their limit is a
/// different, still unverified figure.
fn warn_oversized_videos(
    application: &NativeApplication,
    paths: &[std::path::PathBuf],
    documents: bool,
) {
    if documents {
        return;
    }
    for path in paths {
        if !gtk::gio::content_type_guess(Some(path), None)
            .0
            .starts_with("video/")
        {
            continue;
        }
        let Ok(size) = std::fs::metadata(path).map(|metadata| metadata.len()) else {
            continue;
        };
        if size > crate::model::status::CHAT_VIDEO_WARNING_BYTES {
            application.toast(
                &gettext("This video is {size}. Videos over {limit} may fail to send.")
                    .replace("{size}", &crate::util::bytes(size))
                    .replace(
                        "{limit}",
                        &crate::util::bytes(crate::model::status::CHAT_VIDEO_WARNING_BYTES),
                    ),
            );
        }
    }
}

pub(super) fn clear_attachments(application: &mut NativeApplication) {
    if let Some(chat) = application.open_chat.active_chat.clone() {
        application.send_hd.remove(&chat);
        if let Some(paths) = application.pending_attachments.remove(&chat) {
            for path in &paths {
                application.delete_edited_temp(path);
            }
        }
        application
            .hd_attachments
            .retain(|(owner, _)| owner != &chat);
        let posters: Vec<_> = application
            .staged_video_info
            .iter()
            .filter(|((owner, _), _)| owner == &chat)
            .filter_map(|(_, info)| info.poster.clone())
            .collect();
        for poster in &posters {
            application.delete_edited_temp(poster);
        }
        application
            .staged_video_info
            .retain(|(owner, _), _| owner != &chat);
        application
            .video_cuts
            .retain(|(owner, _), _| owner != &chat);
        application.pending_clipboard_images.remove(&chat);
    }
}

pub(super) fn remove_attachment(application: &mut NativeApplication, path: &std::path::Path) {
    let Some(chat) = application.open_chat.active_chat.clone() else {
        return;
    };
    if let Some(paths) = application.pending_attachments.get_mut(&chat) {
        paths.retain(|staged| staged != path);
        if paths.is_empty() {
            application.pending_attachments.remove(&chat);
        }
    }
    application
        .hd_attachments
        .remove(&(chat.clone(), path.to_path_buf()));
    application
        .video_cuts
        .remove(&(chat.clone(), path.to_path_buf()));
    if let Some(info) = application
        .staged_video_info
        .remove(&(chat.clone(), path.to_path_buf()))
        && let Some(poster) = &info.poster
    {
        application.delete_edited_temp(poster);
    }
    application.delete_edited_temp(path);
    application
        .document_attachments
        .remove(&(chat, path.to_path_buf()));
}
