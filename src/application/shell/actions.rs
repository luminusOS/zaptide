//! Window and message actions installed on the main window.

use super::*;

pub(super) const QUIT_ACCELERATOR: &str = "<Control>q";
pub(super) const CLOSE_ACCELERATOR: &str = "<Control>w";
pub(super) const SEARCH_ACCELERATOR: &str = "<Control>f";

const ACCELERATORS: [(&str, &str); 3] = [
    ("app.quit", QUIT_ACCELERATOR),
    ("win.close", CLOSE_ACCELERATOR),
    ("win.search-chats", SEARCH_ACCELERATOR),
];

pub(super) fn install_accelerators(application: &impl IsA<gtk::Application>) {
    for (action, accelerator) in ACCELERATORS {
        application.set_accels_for_action(action, &[accelerator]);
    }
}

/// Ctrl+W belongs to the dialog in front of the window, so it never closes
/// the window underneath an open dialog.
fn dismiss_visible_dialog(window: &adw::ApplicationWindow) -> bool {
    let Some(dialog) = window.visible_dialog() else {
        return false;
    };
    dialog.close();
    true
}

pub(super) fn install_message_actions(window: &adw::ApplicationWindow, sender: &AppSender) {
    let group = gtk::gio::SimpleActionGroup::new();
    type MessageAction = (&'static str, fn() -> Input);
    let actions: [MessageAction; 16] = [
        ("copy", || Input::CopySelectedText),
        ("copy-image", || Input::CopySelectedImage),
        ("attachment", || Input::ActivateSelectedAttachment),
        ("folder", || Input::ShowSelectedInFolder),
        ("save", || Input::SaveSelectedAttachment),
        ("open-link", || Input::OpenSelectedUri),
        ("quoted", || Input::OpenQuoted),
        ("reply", || Input::ReplySelected),
        ("edit", || Input::EditSelected),
        ("forward", || Input::ShowForward),
        ("select", || Input::StartSelection),
        ("star", || Input::ToggleSelectedStar),
        ("keep", || Input::ToggleSelectedKeep),
        ("unpin", || Input::UnpinSelected),
        ("delete", || Input::DeleteSelected(false)),
        ("delete-everyone", || Input::DeleteSelected(true)),
    ];
    for (name, input) in actions {
        let action = gtk::gio::SimpleAction::new(name, None);
        let sender = sender.clone();
        action.connect_activate(move |_, _| sender.input(input()));
        group.add_action(&action);
    }
    let vote = gtk::gio::SimpleAction::new("vote", Some(gtk::glib::VariantTy::UINT32));
    let vote_sender = sender.clone();
    vote.connect_activate(move |_, choice| {
        if let Some(choice) = choice.and_then(gtk::glib::Variant::get::<u32>) {
            vote_sender.input(Input::VoteOption(choice as usize));
        }
    });
    group.add_action(&vote);
    let pin = gtk::gio::SimpleAction::new("pin", Some(gtk::glib::VariantTy::UINT32));
    let pin_sender = sender.clone();
    pin.connect_activate(move |_, seconds| {
        if let Some(seconds) = seconds.and_then(gtk::glib::Variant::get::<u32>) {
            pin_sender.input(Input::PinSelected(seconds));
        }
    });
    group.add_action(&pin);
    window.insert_action_group("message", Some(&group));
}

pub(super) fn chat_row_action_target(target: &ChatTarget, desired: bool) -> gtk::glib::Variant {
    (target.account.0, target.chat.as_str(), desired).to_variant()
}

pub(super) fn install_chat_row_actions(window: &adw::ApplicationWindow, sender: &AppSender) {
    let group = gtk::gio::SimpleActionGroup::new();
    type ChatRowEntry = (&'static str, fn(bool) -> ChatRowAction);
    let entries: [ChatRowEntry; 9] = [
        ("info", |_| ChatRowAction::Info),
        ("mark-read", ChatRowAction::MarkRead),
        ("pin", ChatRowAction::Pin),
        ("mute", ChatRowAction::Mute),
        ("archive", ChatRowAction::Archive),
        ("close", |_| ChatRowAction::Close),
        ("transcript", |_| ChatRowAction::CopyTranscript),
        ("clear", |_| ChatRowAction::Clear),
        ("delete", |_| ChatRowAction::Delete),
    ];
    let parameter_type = <(u32, String, bool)>::static_variant_type();
    for (name, kind) in entries {
        let action = gtk::gio::SimpleAction::new(name, Some(&parameter_type));
        let sender = sender.clone();
        action.connect_activate(move |_, parameter| {
            if let Some((account, chat, desired)) =
                parameter.and_then(gtk::glib::Variant::get::<(u32, String, bool)>)
            {
                let target = ChatTarget::new(crate::account::AccountId(account), chat);
                sender.input(Input::ChatRowAction(target, kind(desired)));
            }
        });
        group.add_action(&action);
    }
    let review = gtk::gio::SimpleAction::new(
        "archive-uncertainty",
        Some(&<(u32, String, String)>::static_variant_type()),
    );
    let review_sender = sender.clone();
    review.connect_activate(move |_, parameter| {
        if let Some((account, chat, token)) =
            parameter.and_then(gtk::glib::Variant::get::<(u32, String, String)>)
        {
            review_sender.input(Input::ReviewArchiveUncertainty(
                ChatTarget::new(crate::account::AccountId(account), chat),
                token,
            ));
        }
    });
    group.add_action(&review);
    let add = gtk::gio::SimpleAction::new(
        "addtolist",
        Some(&<(u32, String, String, String)>::static_variant_type()),
    );
    let add_sender = sender.clone();
    add.connect_activate(move |_, parameter| {
        if let Some((account, chat, list, list_name)) =
            parameter.and_then(gtk::glib::Variant::get::<(u32, String, String, String)>)
        {
            let target = ChatTarget::new(crate::account::AccountId(account), chat);
            add_sender.input(Input::AddChatToList {
                target,
                list,
                list_name,
            });
        }
    });
    group.add_action(&add);
    let new_list =
        gtk::gio::SimpleAction::new("newlist", Some(&<(u32, String)>::static_variant_type()));
    let new_list_sender = sender.clone();
    new_list.connect_activate(move |_, parameter| {
        if let Some((account, chat)) = parameter.and_then(gtk::glib::Variant::get::<(u32, String)>)
        {
            let target = ChatTarget::new(crate::account::AccountId(account), chat);
            new_list_sender.input(Input::NewListForChat(target));
        }
    });
    group.add_action(&new_list);
    let unavailable = gtk::gio::SimpleAction::new("newlistoff", None);
    unavailable.set_enabled(false);
    group.add_action(&unavailable);
    let unavailable = gtk::gio::SimpleAction::new("listsoff", None);
    unavailable.set_enabled(false);
    group.add_action(&unavailable);
    let member = gtk::gio::SimpleAction::new_stateful("inlist", None, &true.to_variant());
    member.set_enabled(false);
    group.add_action(&member);
    let waiting = gtk::gio::SimpleAction::new_stateful("listpending", None, &false.to_variant());
    waiting.set_enabled(false);
    group.add_action(&waiting);
    window.insert_action_group("chatrow", Some(&group));
}

pub(super) fn install_window_actions(
    application: &adw::Application,
    window: &adw::ApplicationWindow,
    sender: &AppSender,
) {
    let add = |name: &str, activate: Box<dyn Fn()>| {
        let action = gtk::gio::SimpleAction::new(name, None);
        action.connect_activate(move |_, _| activate());
        window.add_action(&action);
    };
    let input = |input: fn() -> Input| -> Box<dyn Fn()> {
        let sender = sender.clone();
        Box::new(move || sender.input(input()))
    };
    let quit = gtk::gio::SimpleAction::new("quit", None);
    let quit_sender = sender.clone();
    quit.connect_activate(move |_, _| quit_sender.input(Input::Quit));
    application.add_action(&quit);
    add("preferences", input(|| Input::ShowPreferences));
    add("shortcuts", input(|| Input::ShowShortcuts));
    add("about", input(|| Input::ShowAbout));
    add("chat-info", input(|| Input::ShowChatInfo));
    add("chat-pin", input(|| Input::ToggleSelectedPin));
    add("chat-mark-unread", input(|| Input::MarkSelectedUnread));
    add("chat-mute", input(|| Input::ToggleSelectedMute));
    add("chat-archive", input(|| Input::ToggleSelectedArchive));
    add("chat-clear", input(|| Input::ClearSelectedChat));
    add("chat-delete", input(|| Input::DeleteSelectedChat));
    add("chat-close", input(|| Input::CloseChat));
    add("show-archived-chats", input(|| Input::ShowArchivedChats));
    add("copy-transcript", input(|| Input::CopyTranscript));
    add("close", {
        let sender = sender.clone();
        let window = window.downgrade();
        Box::new(move || {
            if !window
                .upgrade()
                .is_some_and(|window| dismiss_visible_dialog(&window))
            {
                sender.input(Input::Close);
            }
        })
    });
    add("search-chats", input(|| Input::FocusChatSearch));
    add("new-chat", input(|| Input::ShowNewChat));
    add("saved-shared-texts", input(|| Input::ShowSavedSharedLinks));
    let open_link =
        gtk::gio::SimpleAction::new("open-whatsapp-link", Some(&String::static_variant_type()));
    let link_sender = sender.clone();
    open_link.connect_activate(move |_, value| {
        if let Some(uri) = value.and_then(|value| value.get::<String>()) {
            link_sender.input(Input::OpenExternalWhatsAppLink(uri));
        }
    });
    window.add_action(&open_link);
    add("unlink", input(|| Input::ConfirmRemoveAccount));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_accelerators_are_distinct() {
        let accelerators: std::collections::HashSet<_> = ACCELERATORS
            .iter()
            .map(|(_, accelerator)| accelerator)
            .collect();
        assert_eq!(accelerators.len(), ACCELERATORS.len());
        assert!(ACCELERATORS.contains(&("app.quit", "<Control>q")));
        assert!(ACCELERATORS.contains(&("win.close", "<Control>w")));
        assert!(ACCELERATORS.contains(&("win.search-chats", "<Control>f")));
    }

    #[test]
    #[ignore = "needs a display"]
    fn accelerators_are_installed_and_close_only_dismisses_the_open_dialog() {
        gtk::init().unwrap();
        adw::init().unwrap();
        let app = adw::Application::builder()
            .application_id("org.luminusos.ZapTide.AcceleratorFixture")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        install_accelerators(&app);
        assert_eq!(app.accels_for_action("app.quit"), ["<Control>q"]);
        assert_eq!(app.accels_for_action("win.close"), ["<Control>w"]);
        assert_eq!(app.accels_for_action("win.search-chats"), ["<Control>f"]);

        let window = adw::ApplicationWindow::new(&app);
        window.present();
        assert!(!dismiss_visible_dialog(&window));

        let dialog = adw::AlertDialog::new(Some("Fixture"), None);
        dialog.present(Some(&window));
        assert!(dismiss_visible_dialog(&window));
        let context = gtk::glib::MainContext::default();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(600);
        while std::time::Instant::now() < end {
            context.iteration(false);
        }
        assert!(window.visible_dialog().is_none());
        assert!(window.is_visible());
    }
}
