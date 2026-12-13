use super::dialogs::{DialogAction, DialogActionCallback, cached_avatar, timer_picker_position};
use super::*;
use crate::i18n::gettext;

#[derive(Default)]
pub(super) struct ChatInfoState {
    pub(super) about: Option<(String, adw::ActionRow)>,
    dialog: gtk::glib::WeakRef<adw::Dialog>,
    full_avatar: Option<AvatarPreview>,
    avatar_preview_request: u64,
}

impl ChatInfoState {
    /// Remembers a details dialog shown outside `show_chat_info_dialog`.
    pub(super) fn track(&self, dialog: &adw::Dialog) {
        self.dialog.set(Some(dialog));
    }
}

impl NativeApplication {
    pub(super) fn show_chat_info(&mut self, sender: ComponentSender<Self>) {
        if let Some(chat) = &self.open_chat.active_chat {
            self.show_chat_info_of(ChatTarget::new(self.active_account, chat), sender);
        }
    }

    pub(super) fn show_chat_info_of(&mut self, target: ChatTarget, sender: ComponentSender<Self>) {
        if crate::model::is_channel_id(&target.chat) {
            self.show_channel_info(target.chat, &sender);
            return;
        }
        if let Some(chat) = self.targeted_chat(&target).cloned() {
            self.close_chat_info();
            self.chat_info.about = show_chat_info_dialog(
                &self.window,
                (target.account, &chat),
                &self.contacts,
                self.avatars.get(&chat.id).map(std::path::PathBuf::as_path),
                self.presence.get(&chat.id).copied(),
                (&self.chat_snapshots, &self.avatars),
                &dialog_action_callback(&sender),
            );
            self.chat_info
                .dialog
                .set(self.window.visible_dialog().as_ref());
            if self.chat_info.about.is_some()
                && let Some(backend) = &self.backend
            {
                backend.send(crate::backend::Command::ContactAbout {
                    id: chat.id.clone(),
                });
            }
        }
    }

    pub(super) fn request_full_avatar(&mut self, id: String, preview: AvatarPreview) {
        if !self.owns_avatar_preview(&preview) {
            return;
        }
        self.chat_info.avatar_preview_request =
            self.chat_info.avatar_preview_request.wrapping_add(1);
        let request = self.chat_info.avatar_preview_request;
        if !self
            .backend
            .as_ref()
            .is_some_and(|backend| backend.send_avatar_preview(id, request))
        {
            preview.finish(None);
        }
        self.chat_info.full_avatar = Some(preview);
    }

    pub(super) fn full_avatar_loaded(&self, request: u64, path: Option<std::path::PathBuf>) {
        if request == self.chat_info.avatar_preview_request
            && let Some(preview) = &self.chat_info.full_avatar
            && self.owns_avatar_preview(preview)
        {
            preview.finish(path);
        }
    }

    fn owns_avatar_preview(&self, preview: &AvatarPreview) -> bool {
        self.chat_info
            .dialog
            .upgrade()
            .filter(|dialog| self.window.visible_dialog().as_ref() == Some(dialog))
            .is_some_and(|dialog| preview.belongs_to(&dialog))
    }

    pub(super) fn close_chat_info(&mut self) {
        if let Some(preview) = self.chat_info.full_avatar.take() {
            preview.cancel();
        }
        if let Some(dialog) = self.chat_info.dialog.upgrade() {
            dialog.force_close();
        }
        self.chat_info.dialog.set(None);
        self.chat_info.about = None;
    }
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
        gettext("Group · {count} participants")
            .replace("{count}", &chat.participants.len().to_string())
    } else {
        chat.phone()
            .map(crate::util::phone)
            .unwrap_or_else(|| gettext("Phone number unavailable"))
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
        group.add(&property(&gettext("Saved as"), saved));
    }
    if let Some(push) = contact
        .and_then(|contact| contact.push_name.as_deref())
        .filter(|push| !push.is_empty())
    {
        group.add(&property(&gettext("Name on WhatsApp"), &format!("~{push}")));
    }
    let about = property(&gettext("About"), "");
    about.set_visible(false);
    if chat.phone().is_some() {
        group.add(&about);
    }
    match presence {
        Some((true, _)) => group.add(&property(&gettext("Status"), &gettext("Online"))),
        Some((false, Some(at))) => group.add(&property(
            &gettext("Last seen"),
            &crate::util::moment_stamp(at),
        )),
        _ => {}
    }
    if chat.phone().is_some() {
        page.add(&group);
    }

    let settings = adw::PreferencesGroup::new();
    let now = crate::util::now();
    settings.add(&property(
        &gettext("Notifications"),
        match chat.muted_until {
            Some(until) if until > now && !crate::util::moment_stamp(until).is_empty() => {
                gettext("Muted until {when}").replace("{when}", &crate::util::moment_stamp(until))
            }
            _ if chat.muted(now) => gettext("Muted"),
            _ => gettext("On"),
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
    let mut flags = Vec::new();
    if chat.pinned {
        flags.push(gettext("Pinned"));
    }
    if chat.archived {
        flags.push(gettext("Archived"));
    }
    if !flags.is_empty() {
        settings.add(&property(&gettext("Chat"), &flags.join(" · ")));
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
                .title(
                    gettext("Groups in common ({count})")
                        .replace("{count}", &shared.len().to_string()),
                )
                .build();
            for other in shared {
                let row = adw::ActionRow::builder()
                    .title(&other.name)
                    .use_markup(false)
                    .title_lines(1)
                    .build();
                row.set_subtitle(
                    &crate::i18n::ngettext(
                        "{count} participant",
                        "{count} participants",
                        other.participants.len(),
                    )
                    .replace("{count}", &other.participants.len().to_string()),
                );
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
            gettext("Group Info")
        } else {
            gettext("Contact Info")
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
