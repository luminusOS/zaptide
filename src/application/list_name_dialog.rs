use super::{ChatTarget, Input, NativeApplication, sidebar::list_display_name};
use crate::{
    account::AccountId,
    backend::Command,
    i18n::gettext,
    model::list_name::{self, LIST_NAME_LIMIT, ListNameProblem},
};
use adw::prelude::*;
use relm4::{ComponentSender, adw, gtk};
use std::{cell::RefCell, rc::Rc};

#[derive(Debug)]
pub enum ListNameAction {
    Submit(String),
    Close,
}

/// What the person sees about the name they typed. The text depends on the
/// names of the other lists, which the application keeps current.
struct NameForm {
    entry: adw::EntryRow,
    create: gtk::Button,
    counter: gtk::Label,
    message: gtk::Label,
    existing: RefCell<Vec<String>>,
}

impl NameForm {
    fn refresh(&self) {
        let text = self.entry.text();
        let name = list_name::normalized(&text);
        let problem = list_name::problem(&text, self.existing.borrow().iter().map(String::as_str));
        self.counter
            .set_label(&format!("{}/{}", name.chars().count(), LIST_NAME_LIMIT));
        let message = match problem {
            Some(ListNameProblem::Taken) => {
                Some(gettext("A list named “{list}” already exists.").replace("{list}", name))
            }
            Some(ListNameProblem::TooLong) => Some(
                gettext("Use {max} characters or fewer.")
                    .replace("{max}", &LIST_NAME_LIMIT.to_string()),
            ),
            Some(ListNameProblem::Empty) | None => None,
        };
        let changed = self.message.label() != message.as_deref().unwrap_or("");
        self.message.set_label(message.as_deref().unwrap_or(""));
        self.message.set_visible(message.is_some());
        if message.is_some() {
            self.entry.add_css_class("error");
            if changed {
                self.message.announce(
                    &self.message.label(),
                    gtk::AccessibleAnnouncementPriority::Low,
                );
            }
        } else {
            self.entry.remove_css_class("error");
        }
        self.create.set_sensitive(problem.is_none());
    }
}

pub(super) struct ListNameDialog {
    pub(super) account: AccountId,
    pub(super) dialog: adw::Dialog,
    pub(super) chat: Option<ChatTarget>,
    form: Rc<NameForm>,
}

impl ListNameDialog {
    fn new(
        account: AccountId,
        chat: Option<ChatTarget>,
        chat_name: Option<&str>,
        existing: Vec<String>,
        sender: &ComponentSender<NativeApplication>,
    ) -> Self {
        let entry = adw::EntryRow::builder()
            .title(gettext("Name"))
            .activates_default(true)
            .build();
        let counter = gtk::Label::new(None);
        counter.add_css_class("dim-label");
        counter.add_css_class("numeric");
        counter.set_valign(gtk::Align::Center);
        entry.add_suffix(&counter);
        let message = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .wrap(true)
            .xalign(0.0)
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        message.add_css_class("caption");
        entry.upcast_ref::<gtk::Widget>().update_relation(&[
            gtk::accessible::Relation::DescribedBy(&[message.upcast_ref()]),
        ]);
        let create = gtk::Button::with_label(&gettext("Create"));
        create.add_css_class("suggested-action");
        create.set_sensitive(false);
        let cancel = gtk::Button::with_label(&gettext("Cancel"));
        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(false);
        header.set_show_end_title_buttons(false);
        header.pack_start(&cancel);
        header.pack_end(&create);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_top(4);
        content.set_margin_bottom(12);
        content.set_margin_start(12);
        content.set_margin_end(12);
        let fields = gtk::ListBox::new();
        fields.set_selection_mode(gtk::SelectionMode::None);
        fields.add_css_class("boxed-list");
        fields.append(&entry);
        content.append(&fields);
        content.append(&message);
        if let Some(name) = chat_name {
            let hint = gtk::Label::builder()
                .label(gettext("“{chat}” will be added to the new list.").replace("{chat}", name))
                .halign(gtk::Align::Start)
                .wrap(true)
                .xalign(0.0)
                .margin_start(12)
                .margin_end(12)
                .build();
            hint.add_css_class("caption");
            hint.add_css_class("dim-label");
            content.append(&hint);
            entry.upcast_ref::<gtk::Widget>().update_relation(&[
                gtk::accessible::Relation::DescribedBy(&[message.upcast_ref(), hint.upcast_ref()]),
            ]);
        }
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .title(gettext("New list"))
            .content_width(400)
            .child(&toolbar)
            .default_widget(&create)
            .focus_widget(&entry)
            .build();

        let form = Rc::new(NameForm {
            entry: entry.clone(),
            create: create.clone(),
            counter,
            message,
            existing: RefCell::new(existing),
        });
        form.refresh();
        let changed = form.clone();
        entry.connect_changed(move |_| changed.refresh());

        let cancelled = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = cancelled.upgrade() {
                dialog.close();
            }
        });
        let submitted = dialog.downgrade();
        let submit_sender = sender.clone();
        let submit_entry = entry.clone();
        create.connect_clicked(move |_| {
            send_action(
                &submit_sender,
                &submitted,
                ListNameAction::Submit(submit_entry.text().to_string()),
            );
        });
        let closed_sender = sender.clone();
        dialog.connect_closed(move |dialog| {
            closed_sender.input(Input::ListNameAction(
                dialog.downgrade().into(),
                ListNameAction::Close,
            ));
        });
        Self {
            account,
            dialog,
            chat,
            form,
        }
    }

    fn set_existing(&self, existing: Vec<String>) {
        *self.form.existing.borrow_mut() = existing;
        self.form.refresh();
    }
}

fn send_action(
    sender: &ComponentSender<NativeApplication>,
    dialog: &gtk::glib::WeakRef<adw::Dialog>,
    action: ListNameAction,
) {
    sender.input(Input::ListNameAction(dialog.clone().into(), action));
}

impl NativeApplication {
    /// Names every list the account has or is creating, which a new name
    /// must not repeat.
    fn taken_list_names(&self) -> Vec<String> {
        self.custom_lists
            .iter()
            .flatten()
            .filter_map(|list| list.name.clone())
            .chain(self.list_creating.clone())
            .collect()
    }

    pub(super) fn can_create_list(&self) -> bool {
        self.link.is_connected() && self.custom_lists.is_some() && self.list_creating.is_none()
    }

    /// Opens the dialog for the name of a new list. `chat` is added to the
    /// list once it exists.
    pub(super) fn open_list_name_dialog(
        &mut self,
        chat: Option<ChatTarget>,
        sender: &ComponentSender<Self>,
    ) {
        if !self.can_create_list() || self.list_name_dialog.is_some() {
            return;
        }
        let chat_name = match &chat {
            Some(target) => match self.targeted_chat(target) {
                Some(known) => Some(known.name.clone()),
                None => return,
            },
            None => None,
        };
        let dialog = ListNameDialog::new(
            self.active_account,
            chat,
            chat_name.as_deref(),
            self.taken_list_names(),
            sender,
        );
        dialog.dialog.present(Some(&self.window));
        self.list_name_dialog = Some(dialog);
    }

    pub(super) fn sync_list_name_dialog(&self) {
        if let Some(dialog) = &self.list_name_dialog {
            dialog.set_existing(self.taken_list_names());
        }
    }

    pub(super) fn handle_list_name_action(
        &mut self,
        dialog: adw::Dialog,
        action: ListNameAction,
        sender: &ComponentSender<Self>,
    ) {
        let Some(open) = self
            .list_name_dialog
            .as_ref()
            .filter(|open| open.account == self.active_account && open.dialog == dialog)
        else {
            return;
        };
        match action {
            ListNameAction::Close => self.list_name_dialog = None,
            ListNameAction::Submit(name) => {
                let name = list_name::normalized(&name).to_owned();
                let chat = open.chat.clone();
                let taken = self.taken_list_names();
                if !self.can_create_list()
                    || list_name::problem(&name, taken.iter().map(String::as_str)).is_some()
                    || chat
                        .as_ref()
                        .is_some_and(|target| self.targeted_chat(target).is_none())
                {
                    return;
                }
                let Some(backend) = &self.backend else {
                    return;
                };
                backend.send(Command::CreateList {
                    name: name.clone(),
                    then_add: chat.map(|target| target.chat),
                });
                self.list_creating = Some(name);
                dialog.close();
                self.sync_list_manager(sender);
            }
        }
    }

    /// What the window says when a creation ends.
    pub(super) fn show_list_creation_outcome(
        &mut self,
        list_name: &str,
        outcome: crate::model::ListChangeOutcome,
        chat: Option<&str>,
        added: Option<crate::model::ListChangeOutcome>,
    ) {
        self.list_creating = None;
        let chat = chat.map(|id| {
            self.chat_snapshots
                .iter()
                .find(|known| known.id == id)
                .map(|known| known.name.clone())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| gettext("Unknown chat"))
        });
        let message = creation_message(list_name, outcome, chat.as_deref(), added);
        self.show_list_creation_message(message);
        self.sync_list_name_dialog();
    }
}

pub(super) fn creation_message(
    list_name: &str,
    outcome: crate::model::ListChangeOutcome,
    chat: Option<&str>,
    added: Option<crate::model::ListChangeOutcome>,
) -> String {
    use crate::model::ListChangeOutcome::{Confirmed, Conflict, NameTaken, Rejected, Unavailable};
    let list = list_display_name(Some(list_name));
    let template = match (outcome, chat, added) {
        (Confirmed, Some(_), Some(Confirmed)) => gettext("Created “{list}” and added “{chat}”"),
        (Confirmed, Some(_), _) => gettext("Created “{list}”, but couldn’t add “{chat}”"),
        (Confirmed, None, _) => gettext("Created “{list}”"),
        (NameTaken, ..) => gettext("A list named “{list}” already exists."),
        (Conflict, ..) => gettext(
            "Couldn’t create “{list}” because another device changed your lists. Try again.",
        ),
        (Rejected | Unavailable, ..) => gettext("Couldn’t create “{list}”. Try again."),
    };
    let chat = chat.unwrap_or_default();
    template
        .split("{chat}")
        .map(|part| part.replace("{list}", &list))
        .collect::<Vec<_>>()
        .join(chat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ListChangeOutcome::{Confirmed, Conflict, NameTaken, Rejected, Unavailable};

    #[test]
    fn only_a_confirmed_creation_is_reported_as_created() {
        assert_eq!(
            creation_message("Sunday", Confirmed, None, None),
            "Created “Sunday”"
        );
        for outcome in [Rejected, Unavailable] {
            assert_eq!(
                creation_message("Sunday", outcome, None, None),
                "Couldn’t create “Sunday”. Try again."
            );
        }
        assert_eq!(
            creation_message("Sunday", NameTaken, None, None),
            "A list named “Sunday” already exists."
        );
        assert_eq!(
            creation_message("Sunday", Conflict, None, None),
            "Couldn’t create “Sunday” because another device changed your lists. Try again."
        );
    }

    #[test]
    fn one_message_reports_both_steps_of_create_and_add() {
        assert_eq!(
            creation_message("Sunday", Confirmed, Some("Ana"), Some(Confirmed)),
            "Created “Sunday” and added “Ana”"
        );
        for added in [Rejected, Unavailable, Conflict] {
            assert_eq!(
                creation_message("Sunday", Confirmed, Some("Ana"), Some(added)),
                "Created “Sunday”, but couldn’t add “Ana”"
            );
        }
        assert_eq!(
            creation_message("Sunday", Rejected, Some("Ana"), None),
            "Couldn’t create “Sunday”. Try again."
        );
    }

    #[test]
    fn names_that_look_like_placeholders_stay_literal() {
        assert_eq!(
            creation_message("{chat}", Confirmed, Some("{list}"), Some(Confirmed)),
            "Created “{chat}” and added “{list}”"
        );
    }
}
