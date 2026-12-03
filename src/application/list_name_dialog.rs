use super::{ChatTarget, Input, NativeApplication, sidebar::list_display_name};
use crate::{
    account::AccountId,
    backend::Command,
    i18n::gettext,
    model::{
        CustomChatList, ListChangeOutcome,
        list_name::{self, LIST_NAME_LIMIT, ListNameProblem},
    },
};
use adw::prelude::*;
use relm4::{ComponentSender, adw, gtk};
use std::{cell::RefCell, rc::Rc};

#[derive(Debug)]
pub enum ListNameAction {
    Submit(String),
    Close,
}

#[derive(Clone)]
enum NameTarget {
    Create(Option<ChatTarget>),
    Rename {
        id: String,
        expected_name: Option<String>,
    },
}

impl NameTarget {
    fn list_id(&self) -> Option<&str> {
        match self {
            Self::Rename { id, .. } => Some(id),
            Self::Create(_) => None,
        }
    }

    fn original_name(&self) -> Option<&str> {
        match self {
            Self::Rename { expected_name, .. } => expected_name.as_deref(),
            Self::Create(_) => None,
        }
    }
}

/// What the person sees about the name they typed. The text depends on the
/// names of the other lists, which the application keeps current.
struct NameForm {
    entry: adw::EntryRow,
    editable: gtk::Accessible,
    submit: gtk::Button,
    counter: gtk::Label,
    message: gtk::Label,
    hint: Option<gtk::Label>,
    existing: RefCell<Vec<String>>,
    unavailable: RefCell<Option<String>>,
    original: Option<String>,
    feedback: RefCell<Option<(String, String)>>,
}

impl NameForm {
    fn refresh(&self) {
        let text = self.entry.text();
        let name = list_name::normalized(&text);
        let problem = if self.original.as_deref() == Some(name) {
            None
        } else {
            list_name::problem(&text, self.existing.borrow().iter().map(String::as_str))
        };
        let count = name.chars().count();
        self.counter
            .set_label(&format!("{count}/{LIST_NAME_LIMIT}"));
        let spoken_count = gettext("{count} of {max} characters")
            .replace("{count}", &count.to_string())
            .replace("{max}", &LIST_NAME_LIMIT.to_string());
        self.counter
            .update_property(&[gtk::accessible::Property::Label(&spoken_count)]);
        let name_message = match problem {
            Some(ListNameProblem::Taken) => {
                Some(gettext("A list named “{list}” already exists.").replace("{list}", name))
            }
            Some(ListNameProblem::TooLong) => Some(
                gettext("Use {max} characters or fewer.")
                    .replace("{max}", &LIST_NAME_LIMIT.to_string()),
            ),
            Some(ListNameProblem::Empty) | None => None,
        };
        let unavailable = self.unavailable.borrow();
        let feedback = self.feedback.borrow();
        let message = unavailable
            .as_deref()
            .or(name_message.as_deref())
            .or_else(|| {
                feedback
                    .as_ref()
                    .filter(|(submitted, _)| submitted == name)
                    .map(|(_, message)| message.as_str())
            });
        let changed = self.message.label() != message.unwrap_or("");
        self.message.set_label(message.unwrap_or(""));
        self.message.set_visible(message.is_some());
        if unavailable.is_none() && name_message.is_some() {
            self.entry.add_css_class("error");
        } else {
            self.entry.remove_css_class("error");
        }
        if let Some(message) = message.filter(|_| changed) {
            self.message
                .announce(message, gtk::AccessibleAnnouncementPriority::Low);
        }
        let mut described_by = vec![self.counter.upcast_ref()];
        if message.is_some() {
            described_by.push(self.message.upcast_ref());
        }
        if let Some(hint) = &self.hint {
            described_by.push(hint.upcast_ref());
        }
        self.editable
            .update_relation(&[gtk::accessible::Relation::DescribedBy(&described_by)]);
        self.submit
            .set_sensitive(problem.is_none() && unavailable.is_none());
    }
}

pub(super) struct ListNameDialog {
    pub(super) account: AccountId,
    pub(super) dialog: adw::Dialog,
    target: NameTarget,
    requested: Option<String>,
    feedback: Option<(String, String)>,
    form: Rc<NameForm>,
}

impl ListNameDialog {
    fn new(
        account: AccountId,
        target: NameTarget,
        chat_name: Option<&str>,
        existing: Vec<String>,
        sender: &ComponentSender<NativeApplication>,
    ) -> Self {
        let entry = adw::EntryRow::builder()
            .title(gettext("Name"))
            .activates_default(true)
            .build();
        let rename = target.list_id().is_some();
        if let Some(name) = target.original_name() {
            entry.set_text(name);
            entry.select_region(0, -1);
        }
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
        let submit = gtk::Button::with_label(&if rename {
            gettext("Rename")
        } else {
            gettext("Create")
        });
        submit.add_css_class("suggested-action");
        submit.set_sensitive(false);
        let cancel = gtk::Button::with_label(&gettext("Cancel"));
        let header = adw::HeaderBar::new();
        header.set_show_start_title_buttons(false);
        header.set_show_end_title_buttons(false);
        header.pack_start(&cancel);
        header.pack_end(&submit);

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
        let hint = chat_name.map(|name| {
            let hint = gtk::Label::builder()
                .label(
                    gettext("ZapTide will try to add “{chat}” after creating the list.")
                        .replace("{chat}", name),
                )
                .halign(gtk::Align::Start)
                .wrap(true)
                .xalign(0.0)
                .margin_start(12)
                .margin_end(12)
                .build();
            hint.add_css_class("caption");
            hint.add_css_class("dim-label");
            content.append(&hint);
            hint
        });
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .title(if rename {
                gettext("Rename list")
            } else {
                gettext("New list")
            })
            .content_width(400)
            .child(&toolbar)
            .default_widget(&submit)
            .focus_widget(&entry)
            .build();

        let form = Rc::new(NameForm {
            entry: entry.clone(),
            editable: entry
                .delegate()
                .and_downcast::<gtk::Text>()
                .expect("EntryRow editable")
                .upcast(),
            submit: submit.clone(),
            counter,
            message,
            hint,
            existing: RefCell::new(existing),
            unavailable: RefCell::new(None),
            original: target.original_name().map(str::to_owned),
            feedback: RefCell::new(None),
        });
        form.refresh();
        let changed = Rc::downgrade(&form);
        entry.connect_changed(move |_| {
            if let Some(form) = changed.upgrade() {
                form.refresh();
            }
        });

        let cancelled = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = cancelled.upgrade() {
                dialog.close();
            }
        });
        let submitted = dialog.downgrade();
        let submit_sender = sender.clone();
        let submit_entry = entry.clone();
        submit.connect_clicked(move |_| {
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
            target,
            requested: None,
            feedback: None,
            form,
        }
    }

    fn update(&self, existing: Vec<String>, unavailable: Option<String>) {
        self.form.entry.set_editable(self.requested.is_none());
        *self.form.existing.borrow_mut() = existing;
        *self.form.unavailable.borrow_mut() = unavailable;
        *self.form.feedback.borrow_mut() = self.feedback.clone();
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
    fn taken_list_names(&self, except: Option<&str>) -> Vec<String> {
        self.custom_lists
            .iter()
            .flatten()
            .filter(|list| Some(list.id.as_str()) != except)
            .flat_map(|list| {
                [list.name.clone(), list.pending_rename.clone()]
                    .into_iter()
                    .flatten()
            })
            .chain(self.list_creating.clone())
            .collect()
    }

    pub(super) fn can_create_list(&self) -> bool {
        self.link.is_connected() && self.custom_lists.is_some() && self.list_creating.is_none()
    }

    pub(super) fn list_creation_unavailable(&self, chat: Option<&ChatTarget>) -> Option<String> {
        if !self.link.is_connected() {
            Some(gettext("Connect to WhatsApp to create a list."))
        } else if self.custom_lists.is_none() {
            Some(gettext(
                "Wait for your lists to sync before creating a list.",
            ))
        } else if self.list_creating.is_some() {
            Some(gettext("Wait for the current list to finish creating."))
        } else if chat.is_some_and(|target| {
            !self.visible_targeted_chat(target) || !super::lists::can_join_list(&target.chat)
        }) {
            Some(gettext("This chat is no longer available."))
        } else {
            None
        }
    }

    fn known_list(&self, id: &str) -> Option<&CustomChatList> {
        self.custom_lists
            .as_ref()?
            .iter()
            .find(|list| list.id == id)
    }

    fn list_rename_unavailable(&self, id: &str, expected_name: Option<&str>) -> Option<String> {
        if !self.link.is_connected() {
            return Some(gettext("Connect to WhatsApp to rename a list."));
        }
        if self.custom_lists.is_none() {
            return Some(gettext(
                "Wait for your lists to sync before renaming a list.",
            ));
        }
        let Some(list) = self.known_list(id).filter(|list| list.editable) else {
            return Some(gettext("This list is no longer available."));
        };
        if list.name.as_deref() != expected_name {
            Some(gettext(
                "This list changed. Close this dialog and open Rename again.",
            ))
        } else if !super::list_manager::rename_enabled(list) {
            Some(gettext("Wait for this list to finish syncing."))
        } else {
            None
        }
    }

    fn list_name_unavailable(&self, target: &NameTarget) -> Option<String> {
        match target {
            NameTarget::Create(chat) => self.list_creation_unavailable(chat.as_ref()),
            NameTarget::Rename { id, expected_name } => {
                self.list_rename_unavailable(id, expected_name.as_deref())
            }
        }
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
            NameTarget::Create(chat),
            chat_name.as_deref(),
            self.taken_list_names(None),
            sender,
        );
        dialog.dialog.present(Some(&self.window));
        self.list_name_dialog = Some(dialog);
    }

    pub(super) fn open_rename_list_dialog(&mut self, id: &str, sender: &ComponentSender<Self>) {
        if self.list_name_dialog.is_some() || !self.link.is_connected() {
            return;
        }
        let Some(list) = self
            .known_list(id)
            .filter(|list| super::list_manager::rename_enabled(list))
        else {
            return;
        };
        let dialog = ListNameDialog::new(
            self.active_account,
            NameTarget::Rename {
                id: id.to_owned(),
                expected_name: list.name.clone(),
            },
            None,
            self.taken_list_names(Some(id)),
            sender,
        );
        dialog.dialog.present(Some(&self.window));
        self.list_name_dialog = Some(dialog);
    }

    pub(super) fn sync_list_name_dialog(&mut self) {
        let accepted = self.link.is_connected()
            && self.list_name_dialog.as_ref().is_some_and(|dialog| {
                dialog.requested.as_ref().is_some_and(|name| {
                    dialog
                        .target
                        .list_id()
                        .and_then(|id| self.known_list(id))
                        .and_then(|list| list.pending_rename.as_ref())
                        == Some(name)
                })
            });
        if let Some(dialog) = &mut self.list_name_dialog {
            if accepted {
                dialog.requested = None;
                dialog.dialog.close();
                return;
            }
            if !self.link.is_connected() {
                dialog.requested = None;
            }
        }
        if let Some(dialog) = &self.list_name_dialog {
            let unavailable = self
                .list_name_unavailable(&dialog.target)
                .or_else(|| dialog.requested.as_ref().map(|_| gettext("Renaming…")));
            dialog.update(self.taken_list_names(dialog.target.list_id()), unavailable);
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
            ListNameAction::Close => {
                let target = open.target.clone();
                self.list_name_dialog = None;
                if let Some(id) = target.list_id() {
                    self.focus_list_rename(id);
                }
            }
            ListNameAction::Submit(name) => {
                if open.requested.is_some()
                    || self.window.visible_dialog().as_ref() != Some(&dialog)
                {
                    return;
                }
                let target = open.target.clone();
                let name = list_name::normalized(&name).to_owned();
                if self.list_name_unavailable(&target).is_some() {
                    self.sync_list_name_dialog();
                    return;
                }
                if target.original_name() == Some(&name) {
                    dialog.close();
                    return;
                }
                let taken = self.taken_list_names(target.list_id());
                if list_name::problem(&name, taken.iter().map(String::as_str)).is_some() {
                    self.sync_list_name_dialog();
                    return;
                }
                let Some(backend) = &self.backend else {
                    return;
                };
                match target {
                    NameTarget::Create(chat) => {
                        backend.send(Command::CreateList {
                            name: name.clone(),
                            then_add: chat.map(|target| target.chat),
                        });
                        self.list_creating = Some(name);
                        dialog.close();
                        self.sync_list_manager(sender);
                    }
                    NameTarget::Rename { id, expected_name } => {
                        backend.send(Command::RenameList {
                            list: id,
                            list_name: list_display_name(expected_name.as_deref()),
                            expected_name,
                            name: name.clone(),
                        });
                        if let Some(open) = self.list_name_dialog.as_mut() {
                            open.requested = Some(name);
                            open.feedback = None;
                        }
                        self.sync_list_name_dialog();
                    }
                }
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
        self.show_list_name_message(message);
        self.sync_list_name_dialog();
    }

    pub(super) fn show_list_rename_outcome(
        &mut self,
        list: &str,
        list_name: &str,
        name: &str,
        outcome: ListChangeOutcome,
    ) {
        use ListChangeOutcome::{Confirmed, Conflict, NameTaken, Rejected, Unavailable};
        let message = match outcome {
            Confirmed => gettext("Renamed “{list}”").replace("{list}", name),
            NameTaken => gettext("A list named “{list}” already exists.").replace("{list}", name),
            Unavailable => gettext("Couldn’t rename “{list}”. Check that the list is available.")
                .replace("{list}", list_name),
            Rejected | Conflict => {
                gettext("Couldn’t rename “{list}”. Try again.").replace("{list}", list_name)
            }
        };
        if let Some(open) = self.list_name_dialog.as_mut().filter(|open| {
            open.target.list_id() == Some(list) && open.requested.as_deref() == Some(name)
        }) {
            open.requested = None;
            if outcome == Confirmed {
                open.dialog.close();
            } else {
                open.feedback = Some((name.into(), message));
                self.sync_list_name_dialog();
                return;
            }
        }
        self.show_list_name_message(message);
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
        (Confirmed, Some(_), _) => {
            gettext("Created “{list}”, but adding “{chat}” wasn’t confirmed.")
        }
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

pub(super) fn list_name_toast(message: &str) -> adw::Toast {
    let title = gtk::Label::builder()
        .label(message)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .max_width_chars(42)
        .build();
    adw::Toast::builder().custom_title(&title).build()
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
                "Created “Sunday”, but adding “Ana” wasn’t confirmed."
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
