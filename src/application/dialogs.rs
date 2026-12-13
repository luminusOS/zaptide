use super::*;
use crate::i18n::gettext;
use gtk::glib;

pub(super) type DialogActionCallback = std::rc::Rc<dyn Fn(DialogAction)>;

pub(super) enum DialogAction {
    UnlinkConfirmed,
    CreatePoll(crate::model::PollDraft),
    StartChat { id: String, name: String },
    NewContact { phone: String, name: Option<String> },
    InsertMentionId(String),
    ForwardSelected(Vec<String>),
    SendSticker(std::path::PathBuf),
    PreviewStickerSound(std::path::PathBuf),
    RemoveSticker(std::path::PathBuf),
    UnstarSticker(std::path::PathBuf),
    ShowStarred(ChatTarget),
    OpenStarred { target: ChatTarget, id: String },
    SetDisappearing(ChatTarget, u32),
    ShowFullAvatar(String, chat_info::AvatarPreview),
}

pub(super) fn attach_tile(icon: &str, label: &str, tone: &str) -> gtk::Box {
    let tile = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    let image = gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(20)
        .halign(gtk::Align::Center)
        .css_classes(["zaptide-attach-icon", tone])
        .build();
    tile.append(&image);
    tile.append(
        &gtk::Label::builder()
            .label(label)
            .css_classes(["caption"])
            .build(),
    );
    tile
}

pub(super) fn show_archive_confirmation(
    parent: &adw::ApplicationWindow,
    chat: &crate::model::Chat,
    on_confirm: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Archive Chat?"))
        .body(
            gettext("{name} moves to your archived chats. You can unarchive it at any time.")
                .replace("{name}", &chat.name),
        )
        .build();
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("archive", &gettext("Archive"));
    dialog.set_response_appearance("archive", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("archive"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| {
        if response == "archive" {
            on_confirm();
        }
    });
    dialog.present(Some(parent));
}

pub(super) fn show_chat_deletion_confirmation(
    parent: &adw::ApplicationWindow,
    chat: &crate::model::Chat,
    delete_chat: bool,
    on_confirm: impl Fn() + 'static,
) {
    let (heading, body, response) = if delete_chat {
        (
            gettext("Delete chat?"),
            gettext(
                "This chat will be removed from the list here and on your other linked devices. It reappears if a new message arrives.",
            ),
            gettext("Delete"),
        )
    } else {
        (
            gettext("Clear chat?"),
            gettext(
                "This chat's messages will be cleared here and on your other linked devices. Starred messages are kept.",
            ),
            gettext("Clear"),
        )
    };
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(format!("{}\n\n{body}", chat.name))
        .body_use_markup(false)
        .build();
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("confirm", &response);
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    dialog.connect_response(Some("confirm"), move |_, _| on_confirm());
    dialog.present(Some(parent));
}

pub(super) fn show_remove_account_confirmation(
    parent: &adw::ApplicationWindow,
    name: &str,
    on_action: &DialogActionCallback,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Remove {name}?").replace("{name}", name))
        .body(gettext(
            "Messages saved on this computer will be deleted. Your phone keeps them, and you can link this account again later.",
        ))
        .build();
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("unlink", &gettext("Remove"));
    dialog.set_response_appearance("unlink", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let on_action = on_action.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "unlink" {
            on_action(DialogAction::UnlinkConfirmed);
        }
    });
    dialog.present(Some(parent));
}

pub(super) fn show_status_deletion_confirmation(
    parent: &adw::ApplicationWindow,
    on_confirm: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Delete status?"))
        .body(gettext(
            "This status update will be deleted for everyone. This cannot be undone.",
        ))
        .body_use_markup(false)
        .build();
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("confirm", &gettext("Delete"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    dialog.connect_response(Some("confirm"), move |_, _| on_confirm());
    dialog.present(Some(parent));
}

/// New Poll: a question, 2–12 answers added or removed in place, and a
/// multiple-answer switch. Create stays disabled until the draft is valid.
pub(super) fn show_poll_dialog(parent: &adw::ApplicationWindow, on_action: &DialogActionCallback) {
    use std::{cell::RefCell, rc::Rc};
    const MAX_OPTIONS: usize = 12;
    let dialog = adw::Dialog::builder()
        .title(gettext("New Poll"))
        .content_width(420)
        .content_height(560)
        .build();
    let question = adw::EntryRow::builder()
        .title(gettext("Question"))
        .activates_default(true)
        .build();
    let options_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let add = adw::ButtonRow::builder()
        .title(gettext("Add Option"))
        .start_icon_name("list-add-symbolic")
        .build();
    options_list.append(&add);
    let multiple = adw::SwitchRow::builder()
        .title(gettext("Allow Multiple Answers"))
        .build();
    let quiz = adw::SwitchRow::builder()
        .title(gettext("Quiz"))
        .subtitle(gettext("Choose the correct answer"))
        .build();
    let create = gtk::Button::builder()
        .label(gettext("Create"))
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let options: Rc<RefCell<Vec<(adw::EntryRow, gtk::Button, gtk::CheckButton)>>> = Rc::default();

    // Closures below hold widgets weakly and `options` is emptied when the
    // dialog closes, so no reference cycle keeps the dialog alive.
    let draft = {
        let (question, options, multiple, quiz) = (
            question.downgrade(),
            options.clone(),
            multiple.downgrade(),
            quiz.downgrade(),
        );
        move || crate::model::PollDraft {
            question: question
                .upgrade()
                .map_or_else(String::new, |question| question.text().into()),
            options: options
                .borrow()
                .iter()
                .map(|(row, _, _)| row.text().into())
                .collect(),
            multiple: multiple
                .upgrade()
                .is_some_and(|multiple| multiple.is_active()),
            correct: quiz
                .upgrade()
                .filter(|quiz| quiz.is_active())
                .and_then(|_| {
                    options
                        .borrow()
                        .iter()
                        .position(|(_, _, correct)| correct.is_active())
                }),
        }
    };
    let refresh: Rc<dyn Fn()> = {
        let (draft, options, create, add, quiz, multiple) = (
            draft.clone(),
            options.clone(),
            create.downgrade(),
            add.downgrade(),
            quiz.downgrade(),
            multiple.downgrade(),
        );
        Rc::new(move || {
            let (Some(create), Some(add), Some(quiz), Some(multiple)) = (
                create.upgrade(),
                add.upgrade(),
                quiz.upgrade(),
                multiple.upgrade(),
            ) else {
                return;
            };
            let rows = options.borrow();
            for (index, (row, remove, correct)) in rows.iter().enumerate() {
                row.set_title(&format!("Option {}", index + 1));
                remove.set_visible(rows.len() > 2);
                correct.set_visible(quiz.is_active());
                let label = gettext("Correct answer for option {number}")
                    .replace("{number}", &(index + 1).to_string());
                correct.update_property(&[gtk::accessible::Property::Label(&label)]);
            }
            multiple.set_sensitive(!quiz.is_active());
            add.set_visible(rows.len() < MAX_OPTIONS);
            let valid = draft().validated();
            let missing_answer = quiz.is_active() && draft().correct.is_none();
            create.set_sensitive(valid.is_ok() && !missing_answer);
            let error = valid
                .err()
                .map(gettext)
                .or_else(|| missing_answer.then(|| gettext("Choose the correct answer")));
            create.set_tooltip_text(error.as_deref());
        })
    };
    let add_option: Rc<dyn Fn()> = {
        let (list, options, refresh) = (options_list.downgrade(), options.clone(), refresh.clone());
        Rc::new(move || {
            let Some(list) = list.upgrade() else {
                return;
            };
            let row = adw::EntryRow::builder().activates_default(true).build();
            let correct = gtk::CheckButton::builder()
                .tooltip_text(gettext("Correct answer"))
                .valign(gtk::Align::Center)
                .build();
            correct
                .update_property(&[gtk::accessible::Property::Label(&gettext("Correct answer"))]);
            if let Some((_, _, first)) = options.borrow().first() {
                correct.set_group(Some(first));
            }
            row.add_suffix(&correct);
            let remove = gtk::Button::builder()
                .icon_name("list-remove-symbolic")
                .tooltip_text(gettext("Remove option"))
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular"])
                .build();
            row.add_suffix(&remove);
            let refresh_on_edit = refresh.clone();
            row.connect_changed(move |_| refresh_on_edit());
            let (list_ref, options_ref, refresh_ref, target) = (
                list.downgrade(),
                options.clone(),
                refresh.clone(),
                row.downgrade(),
            );
            remove.connect_clicked(move |_| {
                let (Some(list), Some(target)) = (list_ref.upgrade(), target.upgrade()) else {
                    return;
                };
                let removed = {
                    let mut rows = options_ref.borrow_mut();
                    rows.iter()
                        .position(|(row, _, _)| row == &target)
                        .map(|index| rows.remove(index))
                };
                list.remove(&target);
                drop(removed);
                refresh_ref();
            });
            let position = options.borrow().len() as i32;
            list.insert(&row, position);
            options
                .borrow_mut()
                .push((row.clone(), remove, correct.clone()));
            let refresh_correct = refresh.clone();
            correct.connect_toggled(move |_| refresh_correct());
            refresh();
            row.grab_focus();
        })
    };
    add_option();
    add_option();
    let add_clicked = add_option.clone();
    add.connect_activated(move |_| add_clicked());
    let refresh_question = refresh.clone();
    question.connect_changed(move |_| refresh_question());
    let refresh_multiple = refresh.clone();
    multiple.connect_active_notify(move |_| refresh_multiple());
    let refresh_quiz = refresh.clone();
    quiz.connect_active_notify(move |_| refresh_quiz());

    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    group.add(&question);
    page.add(&group);
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Options"))
        .build();
    group.add(&options_list);
    page.add(&group);
    let group = adw::PreferencesGroup::new();
    group.add(&multiple);
    group.add(&quiz);
    page.add(&group);

    let cancel = gtk::Button::with_label(&gettext("Cancel"));
    let close = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(close) = close.upgrade() {
            close.close();
        }
    });
    let (close, on_action) = (dialog.downgrade(), on_action.clone());
    create.connect_clicked(move |_| {
        if let Ok(draft) = draft().validated() {
            on_action(DialogAction::CreatePoll(draft));
            if let Some(close) = close.upgrade() {
                close.close();
            }
        }
    });
    dialog.connect_closed(move |_| {
        let rows = std::mem::take(&mut *options.borrow_mut());
        drop(rows);
    });
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&create);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));
    dialog.set_default_widget(Some(&create));
    dialog.set_focus(Some(&question));
    dialog.present(Some(parent));
}

pub(super) fn show_new_chat_dialog(
    parent: &adw::ApplicationWindow,
    on_action: &DialogActionCallback,
    contacts: Vec<(String, String, String)>,
    contact_country: Option<usize>,
) {
    let dialog = adw::Dialog::builder()
        .title(gettext("New Chat"))
        .content_width(400)
        .content_height(560)
        .build();
    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettext("Search contacts"))
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(6)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();

    let actions = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let add = adw::ActionRow::builder()
        .title(gettext("New Contact"))
        .subtitle(gettext("Message a phone number"))
        .activatable(true)
        .build();
    add.add_prefix(&gtk::Image::from_icon_name("contact-new-symbolic"));
    add.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let (close, window, contact_action) =
        (dialog.downgrade(), parent.downgrade(), on_action.clone());
    add.connect_activated(move |_| {
        if let (Some(close), Some(window)) = (close.upgrade(), window.upgrade()) {
            close.close();
            new_contact_dialog(&window, &contact_action, contact_country).present(Some(&window));
        }
    });
    actions.append(&add);
    content.append(&actions);

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let placeholder = gtk::Label::builder()
        .label(&if contacts.is_empty() {
            gettext("Contacts from your phone appear here once they sync.")
        } else {
            gettext("No contacts match this search.")
        })
        .wrap(true)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["dim-label"])
        .build();
    list.set_placeholder(Some(&placeholder));
    let rows = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    for (id, name, phone) in contacts {
        let row = adw::ActionRow::builder()
            .title(&name)
            .use_markup(false)
            .title_lines(1)
            .activatable(true)
            .build();
        if name != phone {
            row.set_subtitle(&phone);
        }
        row.add_prefix(&adw::Avatar::new(32, Some(&name), true));
        let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
        rows.borrow_mut()
            .push((row.clone(), format!("{} {digits}", name.to_lowercase())));
        let (close, on_action) = (dialog.downgrade(), on_action.clone());
        row.connect_activated(move |_| {
            on_action(DialogAction::StartChat {
                id: id.clone(),
                name: name.clone(),
            });
            if let Some(close) = close.upgrade() {
                close.close();
            }
        });
        list.append(&row);
    }
    search.connect_search_changed(move |entry| {
        let needle = entry.text().trim().to_lowercase();
        for (row, key) in rows.borrow().iter() {
            row.set_visible(needle.is_empty() || key.contains(&needle));
        }
    });
    content.append(&list);

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&content)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.add_top_bar(&search);
    view.set_content(Some(&scroll));
    dialog.set_child(Some(&view));
    dialog.set_focus(Some(&search));
    dialog.present(Some(parent));
}

fn new_contact_dialog(
    _parent: &adw::ApplicationWindow,
    on_action: &DialogActionCallback,
    contact_country: Option<usize>,
) -> adw::Dialog {
    let dialog = adw::Dialog::builder()
        .title(gettext("New contact"))
        .content_width(440)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let picker = country_picker();
    let country = adw::ComboRow::builder()
        .title(gettext("Country"))
        .model(&picker.model().unwrap())
        .expression(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            None::<gtk::Expression>,
            "string",
        ))
        .enable_search(true)
        .search_match_mode(gtk::StringFilterMatchMode::Substring)
        .selected(contact_country.map_or(picker.selected(), |position| position as u32))
        .build();
    let phone = adw::EntryRow::builder()
        .title(gettext("Phone number"))
        .input_purpose(gtk::InputPurpose::Phone)
        .activates_default(true)
        .build();
    let preview = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    let name = adw::EntryRow::builder()
        .title(gettext("Name (optional)"))
        .activates_default(true)
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let add = gtk::Button::with_label(&gettext("Open Chat"));
    add.add_css_class("suggested-action");
    add.add_css_class("pill");
    add.set_halign(gtk::Align::Center);
    add.set_sensitive(false);
    let header = adw::HeaderBar::new();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    list.append(&country);
    list.append(&phone);
    list.append(&name);
    content.append(&list);
    content.append(&preview);
    content.append(&add);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));
    dialog.set_default_widget(Some(&add));
    let current_number = |country: &adw::ComboRow, phone: &adw::EntryRow| {
        let region = crate::countries::COUNTRIES.get(country.selected() as usize)?;
        new_contact_phone(&phone.text(), region.iso)
    };
    let invalid_number = gettext("Enter a valid phone number");
    let refresh = glib::clone!(
        #[weak]
        country,
        #[weak]
        phone,
        #[weak]
        preview,
        #[weak]
        add,
        move || {
            let number = current_number(&country, &phone);
            add.set_sensitive(number.is_some());
            let label = match number {
                Some(_) => String::new(),
                None if phone.text().trim().is_empty() => String::new(),
                None => invalid_number.clone(),
            };
            preview.set_label(&label);
            preview.set_visible(!label.is_empty());
            phone
                .upcast_ref::<gtk::Widget>()
                .update_property(&[gtk::accessible::Property::Description(&label)]);
        }
    );
    let refresh_country = refresh.clone();
    country.connect_selected_notify(move |_| refresh_country());
    phone.connect_changed(move |_| refresh());
    let open_chat_label = gettext("Open Chat");
    let add_contact_label = gettext("Add Contact");
    name.connect_changed(glib::clone!(
        #[weak]
        add,
        move |name| {
            add.set_label(if name.text().trim().is_empty() {
                &open_chat_label
            } else {
                &add_contact_label
            });
        }
    ));
    let close = dialog.downgrade();
    let on_action = on_action.clone();
    let phone_input = phone.clone();
    add.connect_clicked(move |_| {
        let Some((digits, _)) = current_number(&country, &phone_input) else {
            return;
        };
        on_action(DialogAction::NewContact {
            phone: digits,
            name: Some(name.text().to_string()),
        });
        if let Some(close) = close.upgrade() {
            close.close();
        }
    });
    phone.connect_map(|entry| {
        entry.grab_focus();
    });
    dialog
}

pub(super) fn show_mention_dialog(
    parent: &adw::ApplicationWindow,
    on_action: &DialogActionCallback,
    people: Vec<(String, String, Option<String>)>,
    avatars: &std::collections::HashMap<String, std::path::PathBuf>,
) {
    let dialog = adw::Dialog::builder()
        .title(gettext("Mention"))
        .content_width(380)
        .content_height(520)
        .build();
    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettext("Search participants"))
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(6)
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .margin_top(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .valign(gtk::Align::Start)
        .build();
    list.set_placeholder(Some(
        &gtk::Label::builder()
            .label(gettext("No participants match this search."))
            .margin_top(18)
            .margin_bottom(18)
            .css_classes(["dim-label"])
            .build(),
    ));
    let rows = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    // Photos are decoded in small idle batches so a large group opens at once.
    let mut photos = Vec::new();
    for (id, name, phone) in people {
        let (row, avatar) = mention_row(&name, phone.as_deref());
        let digits = phone
            .as_deref()
            .unwrap_or_default()
            .replace(|c: char| !c.is_ascii_digit(), "");
        if let Some(path) = avatars.get(&id) {
            photos.push((avatar.downgrade(), path.clone()));
        }
        rows.borrow_mut()
            .push((row.clone(), format!("{} {digits}", name.to_lowercase())));
        let (close, on_action) = (dialog.downgrade(), on_action.clone());
        row.connect_activated(move |_| {
            on_action(DialogAction::InsertMentionId(id.clone()));
            if let Some(close) = close.upgrade() {
                close.close();
            }
        });
        list.append(&row);
    }
    search.connect_search_changed(move |entry| {
        let needle = entry.text().trim().to_lowercase();
        for (row, key) in rows.borrow().iter() {
            row.set_visible(needle.is_empty() || key.contains(&needle));
        }
    });
    // Enter picks the first visible match.
    let first = list.clone();
    search.connect_activate(move |_| {
        let mut child = first.first_child();
        while let Some(widget) = child {
            if widget.is_visible()
                && let Some(row) = widget.downcast_ref::<adw::ActionRow>()
            {
                adw::prelude::ActionRowExt::activate(row);
                break;
            }
            child = widget.next_sibling();
        }
    });
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.add_top_bar(&search);
    view.set_content(Some(&scroll));
    dialog.set_child(Some(&view));
    dialog.set_focus(Some(&search));
    dialog.present(Some(parent));
    photos.reverse();
    gtk::glib::idle_add_local(move || {
        for _ in 0..8 {
            let Some((avatar, path)) = photos.pop() else {
                return gtk::glib::ControlFlow::Break;
            };
            if let Some(avatar) = avatar.upgrade() {
                avatar.set_custom_image(cached_texture(&path).as_ref());
            }
        }
        gtk::glib::ControlFlow::Continue
    });
}

/// Participant row shared by the mention dialog and inline suggestions.
pub(super) fn mention_row(name: &str, phone: Option<&str>) -> (adw::ActionRow, adw::Avatar) {
    let row = adw::ActionRow::builder()
        .title(name)
        .use_markup(false)
        .title_lines(1)
        .subtitle_lines(1)
        .activatable(true)
        .build();
    if let Some(phone) = phone.filter(|phone| *phone != name) {
        row.set_subtitle(phone);
    }
    let avatar = adw::Avatar::new(32, Some(name), true);
    row.add_prefix(&avatar);
    (row, avatar)
}

/// Saved photo for a path, decoded once.
pub(super) fn cached_texture(path: &std::path::Path) -> Option<gtk::gdk::Texture> {
    if !avatar_texture_is_referenced(path) {
        return None;
    }
    AVATAR_TEXTURES.with_borrow_mut(|cache| {
        if !cache.contains_key(path) {
            cache.insert(
                path.to_path_buf(),
                crate::native_media_widgets::avatar_texture(path)?,
            );
        }
        cache.get(path).cloned()
    })
}

/// Saved photo for a chat or participant, decoded once per path.
pub(super) fn cached_avatar(
    avatars: &std::collections::HashMap<String, std::path::PathBuf>,
    id: &str,
) -> Option<gtk::gdk::Texture> {
    cached_texture(avatars.get(id)?)
}

/// WhatsApp's own clients forward to at most five chats at once; more looks
/// like spam to its servers.
const FORWARD_LIMIT: usize = 5;

pub(super) fn show_forward_dialog(
    parent: &adw::ApplicationWindow,
    on_action: &DialogActionCallback,
    summary: &str,
    chats: Vec<std::rc::Rc<crate::model::Chat>>,
    avatars: &std::collections::HashMap<String, std::path::PathBuf>,
) {
    let dialog = adw::Dialog::builder()
        .title(gettext("Forward To"))
        .content_width(400)
        .content_height(560)
        .build();
    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettext("Search chats"))
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(6)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    if !summary.is_empty() {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .margin_top(9)
            .margin_bottom(9)
            .margin_start(12)
            .margin_end(12)
            .build();
        card.append(
            &gtk::Label::builder()
                .label(gettext("Forwarding"))
                .xalign(0.0)
                .css_classes(["caption-heading", "dim-label"])
                .build(),
        );
        card.append(
            &gtk::Label::builder()
                .label(summary)
                .xalign(0.0)
                .lines(2)
                .wrap(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        content.append(
            &gtk::Frame::builder()
                .child(&card)
                .css_classes(["card"])
                .build(),
        );
    }

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.set_placeholder(Some(
        &gtk::Label::builder()
            .label(&if chats.is_empty() {
                gettext("No chats to forward to.")
            } else {
                gettext("No chats match this search.")
            })
            .wrap(true)
            .margin_top(18)
            .margin_bottom(18)
            .css_classes(["dim-label"])
            .build(),
    ));
    // Destinations are ticked, then sent together from the header button.
    let send = gtk::Button::builder()
        .label(gettext("Forward"))
        .sensitive(false)
        .halign(gtk::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();
    let picked = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let rows = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    for chat in chats {
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        let row = adw::ActionRow::builder()
            .title(&chat.name)
            .use_markup(false)
            .title_lines(1)
            .subtitle(forward_chat_detail(&chat))
            .activatable_widget(&check)
            .build();
        let avatar = adw::Avatar::new(32, Some(&chat.name), true);
        avatar.set_custom_image(cached_avatar(avatars, &chat.id).as_ref());
        row.add_prefix(&avatar);
        row.add_suffix(&check);
        rows.borrow_mut()
            .push((row.clone(), check.clone(), forward_search_key(&chat)));
        let (picked, send) = (picked.clone(), send.clone());
        check.connect_toggled(move |check| {
            // Checked before borrowing: unticking re-enters this handler.
            if check.is_active() && picked.borrow().len() >= FORWARD_LIMIT {
                check.set_active(false);
                check.error_bell();
                return;
            }
            let mut picked = picked.borrow_mut();
            if check.is_active() {
                picked.push(chat.id.clone());
            } else {
                picked.retain(|id| id != &chat.id);
            }
            send.set_label(&match picked.len() {
                0 => gettext("Forward"),
                count => crate::i18n::ngettext(
                    "Forward to {count} Chat",
                    "Forward to {count} Chats",
                    count,
                )
                .replace("{count}", &count.to_string()),
            });
            send.set_sensitive(!picked.is_empty());
        });
        list.append(&row);
    }
    let (close, on_action) = (dialog.downgrade(), on_action.clone());
    send.connect_clicked(move |_| {
        on_action(DialogAction::ForwardSelected(picked.borrow().clone()));
        if let Some(close) = close.upgrade() {
            close.close();
        }
    });
    let filter_rows = rows.clone();
    search.connect_search_changed(move |entry| {
        let needle = entry.text().trim().to_lowercase();
        // Ticked chats stay visible so nothing is sent to a hidden row.
        for (row, check, key) in filter_rows.borrow().iter() {
            row.set_visible(needle.is_empty() || key.contains(&needle) || check.is_active());
        }
    });
    // Enter ticks the first visible match.
    search.connect_activate(move |_| {
        if let Some((_, check, _)) = rows
            .borrow()
            .iter()
            .find(|(row, check, _)| row.is_visible() && !check.is_active())
        {
            check.set_active(true);
        }
    });
    content.append(&list);

    let header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new(
            &gettext("Forward To"),
            &gettext("Choose up to {limit} chats").replace("{limit}", &FORWARD_LIMIT.to_string()),
        ))
        .build();
    let actions = gtk::Box::builder()
        .halign(gtk::Align::Center)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    actions.append(&send);
    let view = adw::ToolbarView::builder()
        .bottom_bar_style(adw::ToolbarStyle::Raised)
        .build();
    view.add_top_bar(&header);
    view.add_bottom_bar(&actions);
    view.add_top_bar(&search);
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&content)
            .build(),
    ));
    dialog.set_child(Some(&view));
    dialog.set_focus(Some(&search));
    dialog.present(Some(parent));
}

pub(super) fn forward_search_key(chat: &crate::model::Chat) -> String {
    format!("{} {}", chat.name, chat.phone().unwrap_or_default()).to_lowercase()
}

pub(super) fn forward_chat_detail(chat: &crate::model::Chat) -> String {
    if chat.is_group() {
        gettext("Group · {count} participants")
            .replace("{count}", &chat.participants.len().to_string())
    } else {
        chat.phone()
            .map(crate::util::phone)
            .unwrap_or_else(|| gettext("Direct chat"))
    }
}

/// Where the disappearing-messages picker starts, or `None` when this chat's
/// timer cannot be changed here: a group needs its admin, and a timer that is
/// not one of the offered choices is only shown.
pub(super) fn timer_picker_position(chat: &crate::model::Chat, timer: u32) -> Option<u32> {
    let allowed = if chat.is_group() {
        chat.admin
    } else {
        chat.phone().is_some()
    };
    allowed
        .then(|| {
            crate::model::TIMER_CHOICES
                .iter()
                .position(|choice| *choice == timer)
        })
        .flatten()
        .map(|position| position as u32)
}

/// One row of the starred messages list.
pub(super) struct StarredEntry {
    pub chat: String,
    pub id: String,
    pub sender: String,
    pub summary: String,
    pub when: String,
}

/// Starred messages of the open chat; choosing one scrolls to it.
pub(super) fn show_starred_dialog(
    parent: &adw::ApplicationWindow,
    account: crate::account::AccountId,
    on_action: &DialogActionCallback,
    entries: Vec<StarredEntry>,
) {
    let dialog = adw::Dialog::builder()
        .title(gettext("Starred Messages"))
        .content_width(440)
        .content_height(560)
        .build();
    let content: gtk::Widget = if entries.is_empty() {
        adw::StatusPage::builder()
            .icon_name("starred-symbolic")
            .title(gettext("No Starred Messages"))
            .description(gettext("Star a message from its menu to find it here."))
            .css_classes(["zaptide-starred-empty"])
            .vexpand(true)
            .build()
            .upcast()
    } else {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_top(6)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        for entry in entries {
            let row = adw::ActionRow::builder()
                .title(glib_escape(&entry.sender))
                .subtitle(glib_escape(&entry.summary))
                .subtitle_lines(2)
                .activatable(true)
                .build();
            let when = gtk::Box::builder()
                .spacing(4)
                .valign(gtk::Align::Center)
                .build();
            when.append(&decorative_star(STAR_ICON_SIZE));
            when.append(
                &gtk::Label::builder()
                    .label(&entry.when)
                    .css_classes(["caption", "dim-label"])
                    .build(),
            );
            row.add_suffix(&when);
            let (on_action, dialog) = (on_action.clone(), dialog.downgrade());
            let target = ChatTarget::new(account, entry.chat);
            let id = entry.id;
            row.connect_activated(move |_| {
                if let Some(dialog) = dialog.upgrade()
                    && dialog.close()
                {
                    on_action(DialogAction::OpenStarred {
                        target: target.clone(),
                        id: id.clone(),
                    });
                }
            });
            list.append(&row);
        }
        gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list)
            .build()
            .upcast()
    };
    let heading = gtk::Box::builder()
        .spacing(6)
        .halign(gtk::Align::Center)
        .build();
    heading.append(&decorative_star(-1));
    heading.append(
        &gtk::Label::builder()
            .label(gettext("Starred Messages"))
            .css_classes(["title"])
            .build(),
    );
    let header = adw::HeaderBar::builder().title_widget(&heading).build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
}

fn glib_escape(text: &str) -> String {
    gtk::glib::markup_escape_text(text).to_string()
}

#[cfg(test)]
mod contact_dialog_tests {
    use super::*;

    fn capture(window: &adw::ApplicationWindow, name: &str) {
        let Some(directory) = std::env::var_os("ZAPTIDE_CONTACT_SHOTS") else {
            return;
        };
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
        while std::time::Instant::now() < deadline {
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let paintable = gtk::WidgetPaintable::new(Some(window));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(
            snapshot.upcast_ref::<gtk::gdk::Snapshot>(),
            f64::from(window.width()),
            f64::from(window.height()),
        );
        let texture = window
            .native()
            .unwrap()
            .renderer()
            .unwrap()
            .render_texture(snapshot.to_node().unwrap(), None);
        texture
            .save_to_png(std::path::Path::new(&directory).join(name))
            .unwrap();
    }

    fn settle() {
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < deadline {
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn press_key(key: &str) {
        crate::wayland_input(&[key]);
        settle();
    }

    #[test]
    #[ignore = "requires a private Wayland test session"]
    fn new_contact_escape_cancels_and_return_submits_only_valid_numbers() {
        adw::init().unwrap();
        let parent = adw::ApplicationWindow::builder()
            .title("ZapTide contact keyboard fixture")
            .default_width(800)
            .default_height(600)
            .build();
        let submissions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = submissions.clone();
        let action: DialogActionCallback = std::rc::Rc::new(move |action| {
            if let DialogAction::NewContact { phone, .. } = action {
                observed.borrow_mut().push(phone);
            }
        });
        let brazil = contact_country_for_account("5511961234567").unwrap();
        parent.present();
        let dialog = new_contact_dialog(&parent, &action, Some(brazil));
        dialog.present(Some(&parent));
        settle();
        press_key("Return");
        assert!(submissions.borrow().is_empty());
        let content = dialog
            .child()
            .unwrap()
            .downcast::<adw::ToolbarView>()
            .unwrap()
            .content()
            .unwrap();
        let phone = content
            .first_child()
            .unwrap()
            .first_child()
            .unwrap()
            .next_sibling()
            .unwrap()
            .downcast::<adw::EntryRow>()
            .unwrap();
        phone.set_text("(11) 96123-4567");
        press_key("Return");
        assert_eq!(&*submissions.borrow(), &["5511961234567"]);

        let dialog = new_contact_dialog(&parent, &action, Some(brazil));
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        let observed_closed = closed.clone();
        dialog.connect_closed(move |_| observed_closed.set(true));
        dialog.present(Some(&parent));
        settle();
        press_key("Escape");
        assert!(closed.get());
        assert_eq!(submissions.borrow().len(), 1);
        parent.destroy();
    }

    #[test]
    #[ignore = "needs a display"]
    fn new_contact_only_submits_the_previewed_number_on_confirmation() {
        adw::init().unwrap();
        let parent = adw::ApplicationWindow::builder()
            .default_width(800)
            .default_height(600)
            .build();
        let submissions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let observed = submissions.clone();
        let action: DialogActionCallback = std::rc::Rc::new(move |action| {
            if let DialogAction::NewContact { phone, .. } = action {
                observed.borrow_mut().push(phone);
            }
        });
        let brazil = contact_country_for_account("5511961234567").unwrap();
        let dialog = new_contact_dialog(&parent, &action, Some(brazil));
        let toolbar = dialog
            .child()
            .unwrap()
            .downcast::<adw::ToolbarView>()
            .unwrap();
        let content = toolbar.content().unwrap().downcast::<gtk::Box>().unwrap();
        let list = content
            .first_child()
            .unwrap()
            .downcast::<gtk::ListBox>()
            .unwrap();
        let picker = list
            .first_child()
            .unwrap()
            .downcast::<adw::ComboRow>()
            .unwrap();
        let phone = picker
            .next_sibling()
            .unwrap()
            .downcast::<adw::EntryRow>()
            .unwrap();
        let name = phone
            .next_sibling()
            .unwrap()
            .downcast::<adw::EntryRow>()
            .unwrap();
        let label = list
            .next_sibling()
            .unwrap()
            .downcast::<gtk::Label>()
            .unwrap();
        let confirm = dialog
            .default_widget()
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap();
        parent.present();
        dialog.present(Some(&parent));
        assert_eq!(picker.selected(), brazil as u32);
        assert!(picker.enables_search());
        assert!(!confirm.is_sensitive());
        assert_eq!(confirm.halign(), gtk::Align::Center);
        assert!(confirm.has_css_class("pill"));
        assert_eq!(
            confirm.parent().unwrap(),
            content.clone().upcast::<gtk::Widget>()
        );
        assert_eq!(confirm.label().as_deref(), Some("Open Chat"));
        name.set_text("Alice Example");
        assert_eq!(confirm.label().as_deref(), Some("Add Contact"));
        name.set_text("");
        assert_eq!(confirm.label().as_deref(), Some("Open Chat"));
        phone.set_text("11 2345 abcd");
        assert_eq!(label.text(), gettext("Enter a valid phone number"));
        assert!(label.is_visible());
        assert!(!confirm.is_sensitive());
        confirm.emit_clicked();

        phone.set_text("(11) 96123-4567");
        assert!(!label.is_visible());
        assert!(confirm.is_sensitive());
        let argentina = contact_country_for_account("5491123456789").unwrap();
        picker.set_selected(argentina as u32);
        phone.set_text("+55 (11) 96123-4567");
        assert!(!label.is_visible());
        assert!(confirm.is_sensitive());
        assert!(submissions.borrow().is_empty());
        picker.set_selected(brazil as u32);
        capture(&parent, "new-contact-open-chat.png");
        name.set_text("Alice Example");
        capture(&parent, "new-contact-add-contact.png");
        if std::env::var_os("ZAPTIDE_CONTACT_SHOTS").is_some() {
            parent.set_default_size(360, 600);
            capture(&parent, "new-contact-narrow.png");
            parent.set_default_size(800, 600);
        }
        name.set_text("");
        confirm.emit_clicked();
        assert_eq!(&*submissions.borrow(), &["5511961234567"]);

        let reopened = new_contact_dialog(&parent, &action, Some(brazil));
        let toolbar = reopened
            .child()
            .unwrap()
            .downcast::<adw::ToolbarView>()
            .unwrap();
        let content = toolbar.content().unwrap();
        let list = content.first_child().unwrap();
        let phone = list
            .first_child()
            .unwrap()
            .next_sibling()
            .unwrap()
            .downcast::<adw::EntryRow>()
            .unwrap();
        reopened.present(Some(&parent));
        phone.set_text("(11) 2345-6789");
        reopened.close();
        assert_eq!(&*submissions.borrow(), &["5511961234567"]);

        parent.present();
        let child = new_contact_dialog(&parent, &action, Some(brazil));
        child.present(Some(&parent));
        let weak_child = child.downgrade();
        drop(child);
        parent.destroy();
        drop(parent);
        assert!(weak_child.upgrade().is_none());
    }
}
