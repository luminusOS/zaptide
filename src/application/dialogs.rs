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
    ShowFullAvatar(String, AvatarPreview),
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
        .body(format!(
            "{} moves to your archived chats. You can unarchive it at any time.",
            chat.name
        ))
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
        .heading(format!("Remove {name}?"))
        .body(
            "Messages saved on this computer will be deleted. Your phone keeps them, and you can link this account again later.",
        )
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
        .label(if contacts.is_empty() {
            "Contacts from your phone appear here once they sync."
        } else {
            "No contacts match this search."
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
fn cached_avatar(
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
            .label(if chats.is_empty() {
                "No chats to forward to."
            } else {
                "No chats match this search."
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
                0 => "Forward".to_owned(),
                1 => "Forward to 1 Chat".to_owned(),
                count => format!("Forward to {count} Chats"),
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
            "Forward To",
            &format!("Choose up to {FORWARD_LIMIT} chats"),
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

thread_local! {
    /// Small sticker previews by file, so picker rebuilds draw instantly.
    static STICKER_TEXTURES: std::cell::RefCell<
        std::collections::HashMap<std::path::PathBuf, gtk::gdk::Texture>,
    > = std::cell::RefCell::default();
}

/// Loads a sticker preview into `button` off the main thread, once mapped.
pub(super) fn load_sticker_preview(button: &gtk::Button, path: &std::path::Path, size: i32) {
    let show = move |button: &gtk::Button, texture: Option<&gtk::gdk::Texture>| {
        let image = match texture {
            Some(texture) => gtk::Image::from_paintable(Some(texture)),
            None => gtk::Image::from_icon_name("image-missing-symbolic"),
        };
        image.set_pixel_size(size);
        button.set_child(Some(&image));
    };
    if let Some(texture) = STICKER_TEXTURES.with_borrow(|cache| cache.get(path).cloned()) {
        show(button, Some(&texture));
        return;
    }
    button.set_child(Some(&adw::Spinner::new()));
    let path = path.to_path_buf();
    let started = std::cell::Cell::new(false);
    button.connect_map(move |button| {
        if started.replace(true) {
            return;
        }
        let path = path.clone();
        let button = button.downgrade();
        gtk::glib::spawn_future_local(async move {
            let source = path.clone();
            // Decoded to a small RGBA preview; full-size WebP textures made the
            // picker slow and heavy.
            let decoded = gtk::gio::spawn_blocking(move || {
                let bytes = std::fs::read(&source).ok()?;
                if bytes.starts_with(b"PK\x03\x04") {
                    return crate::native_media_widgets::decode_lottie_preview(&bytes);
                }
                let image = image::load_from_memory(&bytes)
                    .ok()?
                    .thumbnail(144, 144)
                    .to_rgba8();
                Some((image.width(), image.height(), image.into_raw()))
            })
            .await
            .ok()
            .flatten();
            let texture = decoded.map(|(width, height, rgba)| {
                gtk::gdk::MemoryTexture::new(
                    width as i32,
                    height as i32,
                    gtk::gdk::MemoryFormat::R8g8b8a8,
                    &gtk::glib::Bytes::from_owned(rgba),
                    width as usize * 4,
                )
                .upcast::<gtk::gdk::Texture>()
            });
            if let Some(texture) = &texture {
                STICKER_TEXTURES.with_borrow_mut(|cache| {
                    if cache.len() >= 500 {
                        cache.clear();
                    }
                    cache.insert(path, texture.clone());
                });
            }
            if let Some(button) = button.upgrade() {
                show(&button, texture.as_ref());
            }
        });
    });
}

type StickerAnimationCallback = std::rc::Rc<dyn Fn()>;

/// Plays an animated sticker while the pointer is over its picker button,
/// and puts the still preview back when it leaves.
fn animate_sticker_on_hover(
    button: &gtk::Button,
    path: &std::path::Path,
) -> (StickerAnimationCallback, StickerAnimationCallback) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let hovering = std::sync::Arc::new(AtomicBool::new(false));
    // Known after the first decode; still stickers are not decoded again.
    let still = std::rc::Rc::new(std::cell::Cell::new(false));
    let playing: std::rc::Rc<
        std::cell::RefCell<
            Option<(
                crate::native_media_widgets::StickerAnimation,
                gtk::gdk::Paintable,
            )>,
        >,
    > = Default::default();
    // Restart from frame 0 for sound previews; a no-op for still stickers.
    let replay: std::rc::Rc<dyn Fn()> = {
        let (hovering, playing, still, path) = (
            hovering.clone(),
            playing.clone(),
            still.clone(),
            path.to_path_buf(),
        );
        let button = button.downgrade();
        std::rc::Rc::new(move || {
            if still.get() {
                return;
            }
            // Keep hover state true while the manual replay decodes, so a
            // concurrent hover enter does not start a second decode.
            hovering.store(true, Ordering::Release);
            let (hovering, playing, still, path) = (
                hovering.clone(),
                playing.clone(),
                still.clone(),
                path.clone(),
            );
            let button = button.clone();
            gtk::glib::spawn_future_local(async move {
                let current = hovering.clone();
                let frames = gtk::gio::spawn_blocking(move || {
                    crate::native_media_widgets::decode_sticker_file(&path, || {
                        current.load(Ordering::Acquire)
                    })
                })
                .await
                .ok()
                .flatten();
                let Some(frames) = frames else {
                    still.set(hovering.load(Ordering::Acquire));
                    return;
                };
                if frames.len() < 2 {
                    still.set(true);
                    return;
                }
                let Some(image) = button
                    .upgrade()
                    .and_then(|button| button.child())
                    .and_downcast::<gtk::Image>()
                else {
                    return;
                };
                if !hovering.load(Ordering::Acquire) {
                    return;
                }
                let Some(preview) = image.paintable() else {
                    return;
                };
                let animation = crate::native_media_widgets::StickerAnimation::new(&image, frames);
                // Restart in sync with the sound instead of resuming mid-loop.
                if let Some((old, _)) = playing.borrow().as_ref() {
                    old.stop();
                }
                animation.play(None);
                *playing.borrow_mut() = Some((animation, preview));
            });
        })
    };
    let hover = gtk::EventControllerMotion::new();
    {
        let (hovering, playing, path) = (hovering.clone(), playing.clone(), path.to_path_buf());
        let button = button.downgrade();
        hover.connect_enter(move |_, _, _| {
            if still.get() || hovering.swap(true, Ordering::AcqRel) {
                return;
            }
            let (hovering, playing, still, path) = (
                hovering.clone(),
                playing.clone(),
                still.clone(),
                path.clone(),
            );
            let button = button.clone();
            gtk::glib::spawn_future_local(async move {
                let current = hovering.clone();
                let frames = gtk::gio::spawn_blocking(move || {
                    crate::native_media_widgets::decode_sticker_file(&path, || {
                        current.load(Ordering::Acquire)
                    })
                })
                .await
                .ok()
                .flatten();
                // Undecodable while still pointed at, not cancelled: treat as still.
                let Some(frames) = frames else {
                    still.set(hovering.load(Ordering::Acquire));
                    return;
                };
                if frames.len() < 2 {
                    still.set(true);
                    return;
                }
                let Some(image) = button
                    .upgrade()
                    .and_then(|button| button.child())
                    .and_downcast::<gtk::Image>()
                else {
                    return;
                };
                // A quick leave and return starts a second decode; the first
                // to finish plays.
                if !hovering.load(Ordering::Acquire) || playing.borrow().is_some() {
                    return;
                }
                let Some(preview) = image.paintable() else {
                    return;
                };
                let animation = crate::native_media_widgets::StickerAnimation::new(&image, frames);
                animation.play(None);
                *playing.borrow_mut() = Some((animation, preview));
            });
        });
    }
    // Closing the picker under the pointer sends no leave; stop there too.
    let rest = std::rc::Rc::new(move |button: &gtk::Button| {
        hovering.store(false, Ordering::Release);
        if let Some((animation, preview)) = playing.borrow_mut().take() {
            animation.stop();
            if let Some(image) = button.child().and_downcast::<gtk::Image>() {
                image.set_paintable(Some(&preview));
            }
        }
    });
    {
        let rest = rest.clone();
        hover.connect_leave(move |controller| {
            if let Some(button) = controller.widget().and_downcast::<gtk::Button>() {
                rest(&button);
            }
        });
    }
    let tile = button.downgrade();
    let stop: std::rc::Rc<dyn Fn()> = {
        let rest = rest.clone();
        std::rc::Rc::new(move || {
            if let Some(button) = tile.upgrade() {
                rest(&button);
            }
        })
    };
    let stop_hover = stop.clone();
    button.connect_unmap(move |button| rest(button));
    button.add_controller(hover);
    (replay, stop_hover)
}

/// Right-click or long-press menu on a picker sticker that can be removed.
fn attach_sticker_menu(
    button: &gtk::Button,
    label: String,
    path: std::path::PathBuf,
    action: fn(std::path::PathBuf) -> DialogAction,
    on_action: &DialogActionCallback,
) {
    let show = {
        let on_action = on_action.clone();
        std::rc::Rc::new(move |button: &gtk::Button| {
            let popover = gtk::Popover::new();
            let item = gtk::Button::builder()
                .label(&label)
                .css_classes(["flat"])
                .build();
            popover.set_child(Some(&item));
            popover.set_parent(button);
            {
                let popover = popover.downgrade();
                let path = path.clone();
                let on_action = on_action.clone();
                item.connect_clicked(move |_| {
                    if let Some(popover) = popover.upgrade() {
                        popover.popdown();
                    }
                    on_action(action(path.clone()));
                });
            }
            popover.connect_closed(|popover| {
                let popover = popover.clone();
                gtk::glib::idle_add_local_once(move || popover.unparent());
            });
            popover.popup();
        })
    };
    let click = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_SECONDARY)
        .build();
    {
        let show = show.clone();
        click.connect_pressed(move |gesture, _, _, _| {
            if let Some(button) = gesture.widget().and_downcast::<gtk::Button>() {
                show(&button);
            }
        });
    }
    button.add_controller(click);
    let press = gtk::GestureLongPress::new();
    press.connect_pressed(move |gesture, _, _| {
        if let Some(button) = gesture.widget().and_downcast::<gtk::Button>() {
            show(&button);
        }
    });
    button.add_controller(press);
}

/// Shows every sticker, with a switch at the bottom to the starred ones.
/// `recent` lists each distinct sticker, `favorites` the starred subset.
/// Stickers copied into `saved_dir` or starred can be removed from the menu.
pub(super) fn sticker_picker_content(
    recent: &[std::path::PathBuf],
    favorites: &[std::path::PathBuf],
    saved_dir: &std::path::Path,
    page: &str,
    on_action: &DialogActionCallback,
) -> (gtk::Box, gtk::Stack) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_size_request(380, 440);
    let stack = gtk::Stack::builder()
        .vexpand(true)
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();
    let all = recent
        .iter()
        .chain(favorites)
        .cloned()
        .fold(Vec::new(), |mut paths, path| {
            if !paths.contains(&path) {
                paths.push(path);
            }
            paths
        });
    // One audible preview at a time across both tabs.
    let playing: std::rc::Rc<std::cell::RefCell<Option<gtk::Button>>> = std::rc::Rc::default();
    let build_page = |stickers: &[std::path::PathBuf], title: String, text: String| {
        if stickers.is_empty() {
            let empty = adw::StatusPage::builder()
                .icon_name("emoji-nature-symbolic")
                .title(title)
                .description(text)
                .vexpand(true)
                .build();
            empty.add_css_class("compact");
            return empty.upcast::<gtk::Widget>();
        }
        let grid = gtk::FlowBox::builder()
            .css_classes(["zaptide-sticker-grid"])
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(4)
            .max_children_per_line(4)
            .column_spacing(4)
            .row_spacing(4)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .valign(gtk::Align::Start)
            .build();
        for (index, path) in stickers.iter().enumerate() {
            let accessible_name =
                gettext("Sticker {number}").replace("{number}", &(index + 1).to_string());
            let button = gtk::Button::builder()
                .css_classes(["flat", "zaptide-sticker"])
                .tooltip_text(&accessible_name)
                .build();
            button.update_property(&[gtk::accessible::Property::Label(&accessible_name)]);
            load_sticker_preview(&button, path, 72);
            let (replay_sticker, stop_sticker) = animate_sticker_on_hover(&button, path);
            if path.starts_with(saved_dir) {
                attach_sticker_menu(
                    &button,
                    gettext("Remove"),
                    path.clone(),
                    DialogAction::RemoveSticker,
                    on_action,
                );
            } else if favorites.contains(path) {
                attach_sticker_menu(
                    &button,
                    gettext("Unstar"),
                    path.clone(),
                    DialogAction::UnstarSticker,
                    on_action,
                );
            }
            let path = path.clone();
            let on_action = on_action.clone();
            let send_path = path.clone();
            let send_action = on_action.clone();
            button.connect_clicked(move |_| {
                send_action(DialogAction::SendSticker(send_path.clone()))
            });
            let tile: gtk::Widget = if picker_sound_sidecar(&path).is_some() {
                let overlay = gtk::Overlay::new();
                overlay.set_child(Some(&button));
                let sound = gtk::Button::builder()
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Start)
                    .css_classes(["osd", "circular", "zaptide-sticker-sound"])
                    .tooltip_text(gettext("Play sticker sound"))
                    .icon_name("audio-volume-muted-symbolic")
                    .build();
                sound.update_property(&[gtk::accessible::Property::Label(&gettext(
                    "Play sticker sound",
                ))]);
                sound.set_margin_top(2);
                sound.set_margin_end(2);
                sound.set_can_target(true);
                sound.set_focusable(true);
                let playing = playing.clone();
                let preview_path = path.clone();
                let preview_action = on_action.clone();
                sound.connect_clicked(move |sound| {
                    // Second press on the playing tile mutes immediately,
                    // like chat stickers. A new tile restarts from frame 0.
                    let is_current = playing.borrow().as_ref().is_some_and(|prev| prev == sound);
                    if is_current {
                        sound.set_icon_name("audio-volume-muted-symbolic");
                        *playing.borrow_mut() = None;
                        stop_sticker();
                    } else {
                        if let Some(previous) = playing.borrow().as_ref() {
                            previous.set_icon_name("audio-volume-muted-symbolic");
                        }
                        sound.set_icon_name("audio-volume-high-symbolic");
                        *playing.borrow_mut() = Some(sound.clone());
                        replay_sticker();
                    }
                    preview_action(DialogAction::PreviewStickerSound(preview_path.clone()));
                });
                overlay.add_overlay(&sound);
                overlay.upcast()
            } else {
                button.upcast()
            };
            let tile = gtk::FlowBoxChild::builder()
                .focusable(false)
                .child(&tile)
                .build();
            grid.append(&tile);
        }
        gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&grid)
            .build()
            .upcast::<gtk::Widget>()
    };
    let folder = gtk::glib::markup_escape_text(&saved_dir.display().to_string());
    let all_text = format!(
        "{}\n\n{}\n{}",
        gettext("Your recently used stickers appear here."),
        gettext("To add your own, copy .webp files into:"),
        folder
    );
    stack.add_titled(
        &build_page(&all, gettext("No Stickers Yet"), all_text),
        Some("all"),
        &gettext("All"),
    );
    stack.add_titled(
        &build_page(
            favorites,
            gettext("No Starred Stickers"),
            gettext("Star a sticker in a chat to keep it here."),
        ),
        Some("starred"),
        &gettext("Starred"),
    );
    stack.set_visible_child_name(if page == "starred" { "starred" } else { "all" });
    let switcher = gtk::StackSwitcher::builder()
        .stack(&stack)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    content.append(&stack);
    content.append(&switcher);
    (content, stack)
}

/// Audio sidecar next to a picker `.webp`, if any. Mirrors the worker's saved
/// sticker convention so the menu can offer a listen button without backend
/// round-trips: same stem with an audio extension in the same folder.
pub(super) fn picker_sound_sidecar(image: &std::path::Path) -> Option<std::path::PathBuf> {
    let stem = image.file_stem()?.to_str()?;
    let dir = image.parent()?;
    ["ogg", "opus", "m4a", "mp3", "wav"]
        .into_iter()
        .map(|extension| dir.join(format!("{stem}.{extension}")))
        .find(|candidate| candidate.is_file())
}

pub(super) fn forward_search_key(chat: &crate::model::Chat) -> String {
    format!("{} {}", chat.name, chat.phone().unwrap_or_default()).to_lowercase()
}

pub(super) fn forward_chat_detail(chat: &crate::model::Chat) -> String {
    if chat.is_group() {
        format!("Group · {} participants", chat.participants.len())
    } else {
        chat.phone()
            .map(crate::util::phone)
            .unwrap_or_else(|| "Direct chat".into())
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

#[derive(Clone)]
pub struct AvatarPreview {
    popover: gtk::glib::SendWeakRef<gtk::Popover>,
    viewport: gtk::glib::SendWeakRef<gtk::ScrolledWindow>,
    picture: gtk::glib::SendWeakRef<gtk::Picture>,
    spinner: gtk::glib::SendWeakRef<gtk::Spinner>,
    status: gtk::glib::SendWeakRef<gtk::Label>,
    token: crate::native_media::DecodeToken,
    ticket: crate::native_media::DecodeTicket,
}

impl std::fmt::Debug for AvatarPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvatarPreview").finish_non_exhaustive()
    }
}

impl AvatarPreview {
    fn mapped_popover(&self) -> Option<gtk::Popover> {
        self.popover
            .upgrade()
            .filter(|popover| self.ticket.is_current() && popover.is_mapped())
    }

    pub(super) fn belongs_to(&self, dialog: &adw::Dialog) -> bool {
        self.mapped_popover()
            .and_then(|popover| popover.ancestor(adw::Dialog::static_type()))
            .as_ref()
            == Some(dialog.upcast_ref())
    }

    pub(super) fn cancel(&self) {
        self.token.cancel();
        if let Some(popover) = self.popover.upgrade() {
            popover.popdown();
        }
    }

    pub(super) fn finish(&self, path: Option<std::path::PathBuf>) {
        if let Some(path) = path {
            let preview = self.clone();
            crate::native_media_widgets::decode_avatar_async(
                path,
                self.ticket.clone(),
                move |texture| preview.present_result(texture.as_ref()),
            );
        } else {
            self.present_result(None);
        }
    }

    fn present_result(&self, texture: Option<&gtk::gdk::Texture>) {
        let Some(popover) = self.mapped_popover() else {
            return;
        };
        let has_image = self.picture.upgrade().is_some_and(|picture| {
            if let Some(texture) = texture {
                picture.set_paintable(Some(texture));
            }
            picture.paintable().is_some()
        });
        if let Some(viewport) = self.viewport.upgrade() {
            size_avatar_preview(&popover, &viewport);
            viewport.set_visible(has_image);
        }
        if let Some(spinner) = self.spinner.upgrade() {
            spinner.stop();
            spinner.set_visible(false);
        }
        if let Some(status) = self.status.upgrade() {
            if texture.is_some() {
                status.set_visible(false);
            } else {
                status.set_label(&if has_image {
                    gettext("Showing smaller picture")
                } else {
                    gettext("No profile picture")
                });
                status.set_visible(true);
            }
        }
    }
}

fn size_avatar_preview(popover: &gtk::Popover, viewport: &gtk::ScrolledWindow) {
    let Some(info) = popover
        .ancestor(adw::ToolbarView::static_type())
        .and_downcast::<adw::ToolbarView>()
    else {
        return;
    };
    // Reserve space for the popover's arrow, padding, Close button and feedback.
    let width = (info.width() - 80).clamp(1, 240);
    let height = (info.height() - 160).clamp(1, 240);
    viewport.set_size_request(width, height);
}

fn avatar_preview_button(
    avatar: &adw::Avatar,
    fallback: Option<gtk::gdk::Texture>,
    id: String,
    on_action: DialogActionCallback,
) -> (gtk::MenuButton, crate::native_media::DecodeToken) {
    let label = gettext("View larger picture");
    let button = gtk::MenuButton::builder()
        .halign(gtk::Align::Center)
        .tooltip_text(&label)
        .css_classes(["flat", "circular"])
        .build();
    button.set_child(Some(avatar));
    button.update_property(&[gtk::accessible::Property::Label(&label)]);
    let popover = gtk::Popover::builder()
        .autohide(true)
        .position(gtk::PositionType::Bottom)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    let picture = gtk::Picture::builder()
        .alternative_text(gettext("Profile picture"))
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .build();
    // A size request alone is only a minimum; the viewport drops the texture's natural size.
    let viewport = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .focusable(false)
        .propagate_natural_width(false)
        .propagate_natural_height(false)
        .child(&picture)
        .build();
    let spinner = gtk::Spinner::builder().halign(gtk::Align::Center).build();
    let status = gtk::Label::builder().wrap(true).build();
    let close = gtk::Button::builder()
        .label(gettext("Close"))
        .halign(gtk::Align::Center)
        .build();
    let close_popover = popover.downgrade();
    let avatar_button = button.downgrade();
    close.connect_clicked(move |_| {
        if let Some(popover) = close_popover.upgrade() {
            popover.popdown();
        }
        if let Some(button) = avatar_button.upgrade() {
            button.grab_focus();
        }
    });
    content.append(&viewport);
    content.append(&spinner);
    content.append(&status);
    content.append(&close);
    popover.set_child(Some(&content));
    button.set_popover(Some(&popover));

    let owner_token = crate::native_media::DecodeToken::default();
    let token = owner_token.clone();
    let cancel = owner_token.clone();
    popover.connect_unmap(move |_| cancel.cancel());
    let (viewport, picture, spinner, status) = (
        viewport.downgrade(),
        picture.downgrade(),
        spinner.downgrade(),
        status.downgrade(),
    );
    popover.connect_map(move |popover| {
        let (Some(frame), Some(image), Some(progress), Some(feedback)) = (
            viewport.upgrade(),
            picture.upgrade(),
            spinner.upgrade(),
            status.upgrade(),
        ) else {
            return;
        };
        image.set_paintable(fallback.as_ref());
        size_avatar_preview(popover, &frame);
        frame.set_visible(fallback.is_some());
        progress.set_visible(true);
        progress.start();
        feedback.set_label(&gettext("Loading profile picture…"));
        feedback.set_visible(true);
        on_action(DialogAction::ShowFullAvatar(
            id.clone(),
            AvatarPreview {
                popover: popover.downgrade().into(),
                viewport: viewport.clone().into(),
                picture: picture.clone().into(),
                spinner: spinner.clone().into(),
                status: status.clone().into(),
                ticket: token.issue(),
                token: token.clone(),
            },
        ));
    });
    (button, owner_token)
}

/// Contact or group details: photo, name, number, and group members.
pub(super) fn show_chat_info_dialog(
    parent: &adw::ApplicationWindow,
    chat: (crate::account::AccountId, &crate::model::Chat),
    contacts: &std::collections::HashMap<String, crate::model::Contact>,
    avatar: Option<&std::path::Path>,
    presence: Option<(bool, Option<i64>)>,
    directory: (
        &[std::rc::Rc<crate::model::Chat>],
        &std::collections::HashMap<String, std::path::PathBuf>,
    ),
    on_action: &DialogActionCallback,
) -> Option<(String, adw::ActionRow)> {
    let (account, chat) = chat;
    let target = ChatTarget::new(account, &chat.id);
    let (chats, avatars) = directory;
    let name_of = |id: &str| {
        sender_label(
            contacts
                .get(id)
                .and_then(crate::model::Contact::display_name),
            id,
        )
    };
    let page = adw::PreferencesPage::new();

    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    let picture = adw::Avatar::new(96, Some(&chat.name), true);
    let image = avatar.and_then(crate::native_media_widgets::avatar_texture);
    picture.set_custom_image(image.as_ref());
    let (preview, preview_token) =
        avatar_preview_button(&picture, image, chat.id.clone(), on_action.clone());
    preview.set_margin_bottom(6);
    header.append(&preview);
    header.append(
        &gtk::Label::builder()
            .label(&chat.name)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["title-2"])
            .build(),
    );
    let detail = if chat.is_group() {
        format!("Group · {} participants", chat.participants.len())
    } else {
        chat.phone()
            .map(crate::util::phone)
            .unwrap_or_else(|| "Phone number unavailable".into())
    };
    header.append(
        &gtk::Label::builder()
            .label(&detail)
            .css_classes(["dim-label"])
            .build(),
    );
    let group = adw::PreferencesGroup::new();
    group.add(&header);
    page.add(&group);

    let group = adw::PreferencesGroup::new();
    if let Some(phone) = chat.phone() {
        let phone = crate::util::phone(phone);
        let row = adw::ActionRow::builder()
            .title(gettext("Phone"))
            .use_markup(false)
            .subtitle(&phone)
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        let copy = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(gettext("Copy phone number"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        copy.connect_clicked(move |button| {
            crate::native_portals::NativePortals::write_clipboard_text(&button.clipboard(), &phone);
            button.set_icon_name("object-select-symbolic");
        });
        row.add_suffix(&copy);
        group.add(&row);
    }
    let contact = contacts.get(&chat.id);
    let property = |title: &str, value: &str| {
        let row = adw::ActionRow::builder()
            .title(title)
            .use_markup(false)
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        // Set after `use-markup` is off: names such as "DNC&G" are not markup.
        row.set_subtitle(value);
        row
    };
    if let Some(saved) = contact
        .and_then(|contact| contact.full_name.as_deref())
        .filter(|saved| !saved.is_empty())
    {
        group.add(&property("Saved as", saved));
    }
    if let Some(push) = contact
        .and_then(|contact| contact.push_name.as_deref())
        .filter(|push| !push.is_empty())
    {
        group.add(&property("Name on WhatsApp", &format!("~{push}")));
    }
    let about = property("About", "");
    about.set_visible(false);
    if chat.phone().is_some() {
        group.add(&about);
    }
    match presence {
        Some((true, _)) => group.add(&property("Status", "Online")),
        Some((false, Some(at))) => {
            group.add(&property("Last seen", &crate::util::moment_stamp(at)))
        }
        _ => {}
    }
    if chat.phone().is_some() {
        page.add(&group);
    }

    let settings = adw::PreferencesGroup::new();
    let now = crate::util::now();
    settings.add(&property(
        "Notifications",
        match chat.muted_until {
            Some(until) if until > now && !crate::util::moment_stamp(until).is_empty() => {
                format!("Muted until {}", crate::util::moment_stamp(until))
            }
            _ if chat.muted(now) => "Muted".to_owned(),
            _ => "On".to_owned(),
        }
        .as_str(),
    ));
    let timer = chat.ephemeral_expiration.unwrap_or(0);
    match timer_picker_position(chat, timer) {
        Some(position) => {
            // Direct chats may always change it; a group only for its admins.
            let labels: Vec<String> = crate::model::TIMER_CHOICES
                .iter()
                .map(|seconds| crate::model::timer_label(*seconds))
                .collect();
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            let row = adw::ComboRow::builder()
                .title(gettext("Disappearing messages"))
                .subtitle(gettext(
                    "New messages in this chat disappear after this time",
                ))
                .model(&gtk::StringList::new(&labels))
                .selected(position)
                .build();
            let on_action = on_action.clone();
            let target = target.clone();
            row.connect_selected_notify(move |row| {
                if let Some(seconds) = crate::model::TIMER_CHOICES.get(row.selected() as usize) {
                    on_action(DialogAction::SetDisappearing(target.clone(), *seconds));
                }
            });
            settings.add(&row);
        }
        None if timer > 0 => {
            settings.add(&property(
                &gettext("Disappearing messages"),
                &crate::model::timer_label(timer),
            ));
        }
        None => {}
    }
    let flags: Vec<&str> = [(chat.pinned, "Pinned"), (chat.archived, "Archived")]
        .into_iter()
        .filter_map(|(on, label)| on.then_some(label))
        .collect();
    if !flags.is_empty() {
        settings.add(&property("Chat", &flags.join(" · ")));
    }
    page.add(&settings);

    let starred_group = adw::PreferencesGroup::new();
    let starred = adw::ActionRow::builder()
        .title(gettext("Starred Messages"))
        .activatable(true)
        .build();
    starred.add_prefix(&gtk::Image::from_icon_name("starred-symbolic"));
    starred.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    let on_action = on_action.clone();
    starred.connect_activated(move |row| {
        if let Some(dialog) = row
            .ancestor(adw::Dialog::static_type())
            .and_downcast::<adw::Dialog>()
        {
            dialog.close();
        }
        on_action(DialogAction::ShowStarred(target.clone()));
    });
    starred_group.add(&starred);
    page.add(&starred_group);

    if !chat.is_group() {
        let mut shared: Vec<&crate::model::Chat> = chats
            .iter()
            .map(std::rc::Rc::as_ref)
            .filter(|other| other.is_group() && other.participants.contains(&chat.id))
            .collect();
        if !shared.is_empty() {
            shared.sort_by_cached_key(|other| other.name.to_lowercase());
            let group = adw::PreferencesGroup::builder()
                .title(format!("Groups in common ({})", shared.len()))
                .build();
            for other in shared {
                let row = adw::ActionRow::builder()
                    .title(&other.name)
                    .use_markup(false)
                    .title_lines(1)
                    .build();
                row.set_subtitle(&format!("{} participants", other.participants.len()));
                let photo = adw::Avatar::new(32, Some(&other.name), true);
                photo.set_custom_image(cached_avatar(avatars, &other.id).as_ref());
                row.add_prefix(&photo);
                group.add(&row);
            }
            page.add(&group);
        }
    }

    if chat.is_group() && !chat.participants.is_empty() {
        let group = adw::PreferencesGroup::builder()
            .title(gettext("Participants"))
            .build();
        let mut members: Vec<_> = chat
            .participants
            .iter()
            .map(|id| (name_of(id), id))
            .collect();
        members.sort_by_cached_key(|(name, _)| name.to_lowercase());
        for (name, id) in members {
            let row = adw::ActionRow::builder()
                .title(&name)
                .use_markup(false)
                .build();
            if let Some(phone) = crate::model::phone_of(id).map(crate::util::phone)
                && phone != name
            {
                row.set_subtitle(&phone);
            }
            row.add_prefix(&adw::Avatar::new(32, Some(&name), true));
            group.add(&row);
        }
        page.add(&group);
    }

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    let dialog = adw::Dialog::builder()
        .title(if chat.is_group() {
            "Group Info"
        } else {
            "Contact Info"
        })
        .content_width(400)
        .content_height(if chat.is_group() { 600 } else { 560 })
        .child(&view)
        .build();
    let preview = preview.downgrade();
    dialog.connect_closed(move |_| {
        preview_token.cancel();
        if let Some(preview) = preview.upgrade() {
            preview.popdown();
        }
    });
    dialog.present(Some(parent));
    chat.phone().map(|_| (chat.id.clone(), about))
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

    fn press_key(keysym: u32) {
        let status = std::process::Command::new("python3")
            .args(["-c", r#"
import ctypes as c
import sys
x = c.CDLL('libX11.so.6')
xt = c.CDLL('libXtst.so.6')
D, W = c.c_void_p, c.c_ulong
x.XOpenDisplay.argtypes = [c.c_char_p]
x.XOpenDisplay.restype = D
x.XDefaultRootWindow.argtypes = [D]
x.XDefaultRootWindow.restype = W
x.XQueryTree.argtypes = [D, W, c.POINTER(W), c.POINTER(W), c.POINTER(c.POINTER(W)), c.POINTER(c.c_uint)]
x.XFetchName.argtypes = [D, W, c.POINTER(c.c_char_p)]
x.XFree.argtypes = [c.c_void_p]
x.XSetInputFocus.argtypes = [D, W, c.c_int, W]
x.XKeysymToKeycode.argtypes = [D, W]
x.XKeysymToKeycode.restype = c.c_uint
xt.XTestFakeKeyEvent.argtypes = [D, c.c_uint, c.c_int, W]
x.XSync.argtypes = [D, c.c_int]
x.XCloseDisplay.argtypes = [D]
d = x.XOpenDisplay(None)
assert d
root = x.XDefaultRootWindow(d)
r, parent, children, count = W(), W(), c.POINTER(W)(), c.c_uint()
assert x.XQueryTree(d, root, c.byref(r), c.byref(parent), c.byref(children), c.byref(count))
found = None
names = []
for child in children[:count.value]:
    name = c.c_char_p()
    if x.XFetchName(d, child, c.byref(name)):
        names.append(name.value)
        if name.value in (b'ZapTide contact keyboard fixture', b'New contact'):
            found = child
        x.XFree(name)
x.XFree(children)
assert found is not None, names
x.XSetInputFocus(d, found, 2, 0)
key = x.XKeysymToKeycode(d, int(sys.argv[1]))
assert key
assert xt.XTestFakeKeyEvent(d, key, 1, 0)
assert xt.XTestFakeKeyEvent(d, key, 0, 0)
x.XSync(d, 0)
x.XCloseDisplay(d)
"#])
            .arg(keysym.to_string())
            .status()
            .unwrap();
        assert!(status.success());
        settle();
    }

    #[test]
    #[ignore = "needs private Xvfb, Python, X11 and XTest"]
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
        press_key(0xff0d);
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
        press_key(0xff0d);
        assert_eq!(&*submissions.borrow(), &["5511961234567"]);

        let dialog = new_contact_dialog(&parent, &action, Some(brazil));
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        let observed_closed = closed.clone();
        dialog.connect_closed(move |_| observed_closed.set(true));
        dialog.present(Some(&parent));
        settle();
        press_key(0xff1b);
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

#[cfg(test)]
mod sticker_menu_tests {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn sticker_picker_has_one_interactive_target_per_tile() {
        adw::init().unwrap();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("../../data/style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.webp");
        let actions = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = actions.clone();
        let callback: DialogActionCallback = std::rc::Rc::new(move |action| {
            if matches!(action, DialogAction::SendSticker(_)) {
                observed.set(observed.get() + 1);
            }
        });
        let (content, stack) = sticker_picker_content(&[path], &[], dir.path(), "all", &callback);
        let window = gtk::Window::builder().child(&content).build();
        window.present();
        let scroller = stack
            .child_by_name("all")
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let viewport = scroller
            .child()
            .unwrap()
            .downcast::<gtk::Viewport>()
            .unwrap();
        let grid = viewport
            .child()
            .unwrap()
            .downcast::<gtk::FlowBox>()
            .unwrap();
        let tile = grid.child_at_index(0).unwrap();
        let button = tile.child().unwrap().downcast::<gtk::Button>().unwrap();
        assert!(
            !tile.is_focusable(),
            "only the sticker button should take focus"
        );
        assert!(button.is_focusable());
        let context = gtk::glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while tile.width() == 0 && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        assert!(tile.width() > 0);
        let bounds = button.compute_bounds(&tile).unwrap();
        assert_eq!(
            tile.width() as f32,
            bounds.width(),
            "no second hover area outside the button"
        );
        assert_eq!(tile.height() as f32, bounds.height());
        assert_eq!(bounds.x(), 0.0);
        assert_eq!(bounds.y(), 0.0);
        button.emit_clicked();
        assert_eq!(actions.get(), 1);
        window.destroy();
    }

    #[test]
    #[ignore = "needs a display"]
    fn lottie_picker_preview_displays_a_texture() {
        use std::io::Write;
        gtk::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sticker.webp");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        archive
            .start_file("animation.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(br#"{"v":"5.7.6","fr":10,"ip":0,"op":3,"w":64,"h":64,"layers":[{"ty":4,"ind":1,"ip":0,"op":3,"shapes":[{"ty":"rc","p":{"a":0,"k":[32,32]},"s":{"a":0,"k":[30,30]},"r":{"a":0,"k":0}},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}}]}]}"#).unwrap();
        archive.finish().unwrap();
        let window = gtk::Window::new();
        let button = gtk::Button::new();
        load_sticker_preview(&button, &path, 72);
        window.set_child(Some(&button));
        window.present();
        let context = gtk::glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while button
            .child()
            .is_some_and(|child| child.is::<adw::Spinner>())
            && std::time::Instant::now() < deadline
        {
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let image = button.child().unwrap().downcast::<gtk::Image>().unwrap();
        assert!(
            image
                .paintable()
                .is_some_and(|paintable| paintable.is::<gtk::gdk::Texture>())
        );
        window.destroy();
    }

    #[test]
    #[ignore = "needs a display"]
    fn closing_sticker_menu_releases_popover() {
        gtk::init().unwrap();
        let window = gtk::Window::new();
        let button = gtk::Button::new();
        window.set_child(Some(&button));
        window.present();
        let callback: DialogActionCallback = std::rc::Rc::new(|_| {});
        attach_sticker_menu(
            &button,
            "Remove".into(),
            "/synthetic/sticker.webp".into(),
            DialogAction::RemoveSticker,
            &callback,
        );
        let controllers = button.observe_controllers();
        for index in 0..controllers.n_items() {
            if let Ok(gesture) = controllers
                .item(index)
                .unwrap()
                .downcast::<gtk::GestureClick>()
                && gesture.button() == gtk::gdk::BUTTON_SECONDARY
            {
                gesture.emit_by_name::<()>("pressed", &[&1i32, &0.0f64, &0.0f64]);
            }
        }
        let popover = button
            .last_child()
            .unwrap()
            .downcast::<gtk::Popover>()
            .unwrap();
        let weak = popover.downgrade();
        popover.popdown();
        let context = gtk::glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        assert!(popover.parent().is_none());
        drop(popover);
        assert!(weak.upgrade().is_none(), "closed menu must be released");
        window.destroy();
    }
}
