use super::{
    ChatTarget, Input, NativeApplication, list_color_picker::ListColorPicker,
    sidebar::list_display_name,
};
use crate::{
    account::AccountId,
    i18n::{gettext, ngettext},
    model::{
        CustomChatList, ListChangeOutcome,
        list_color::{default_list_color_choice, list_color_choice},
        list_members::ListMembers,
        list_name::{self, LIST_NAME_LIMIT, ListNameProblem},
    },
};
use adw::prelude::*;
use relm4::{ComponentSender, adw, gtk};
use std::{cell::RefCell, rc::Rc};

#[derive(Debug)]
pub enum ListNameAction {
    /// `color` is set only when the person chose a swatch other than the one
    /// the dialog opened with.
    Submit {
        name: String,
        color: Option<i32>,
    },
    Close,
    OpenMembers,
    ApplyMembers(Vec<(String, bool)>),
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
    picker: ListColorPicker,
    counter: gtk::Label,
    message: gtk::Label,
    hint: Option<gtk::Label>,
    existing: RefCell<Vec<String>>,
    unavailable: RefCell<Option<String>>,
    original: RefCell<Option<String>>,
    rename: bool,
    feedback: RefCell<Option<(String, String)>>,
    members: RefCell<ListMembers>,
    members_row: adw::ActionRow,
    chat_names: RefCell<Vec<(String, String)>>,
}

impl NameForm {
    fn refresh(&self) {
        let text = self.entry.text();
        let name = list_name::normalized(&text);
        let problem = if self.original.borrow().as_deref() == Some(name) {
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
        let membership_changed = self.members.borrow().changes() != (vec![], vec![]);
        let count = self.members.borrow().count();
        self.members_row.set_subtitle(&if count == 0 {
            gettext("No chats selected yet")
        } else {
            ngettext("{count} chat selected", "{count} chats selected", count)
                .replace("{count}", &count.to_string())
        });
        if let Some(hint) = &self.hint {
            let selected = self.members.borrow().selected();
            let text = match selected.as_slice() {
                [] => String::new(),
                [id] => {
                    let names = self.chat_names.borrow();
                    let name = names
                        .iter()
                        .find(|(known, _)| known == id)
                        .map(|(_, name)| name.as_str())
                        .filter(|name| !name.trim().is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| gettext("Unknown chat"));
                    gettext("ZapTide will try to add “{chat}” after creating the list.")
                        .replace("{chat}", &name)
                }
                _ => ngettext(
                    "ZapTide will try to add {count} chat after creating the list.",
                    "ZapTide will try to add {count} chats after creating the list.",
                    selected.len(),
                )
                .replace("{count}", &selected.len().to_string()),
            };
            hint.set_label(&text);
            hint.set_visible(!text.is_empty());
        }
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
        if let Some(hint) = self.hint.as_ref().filter(|hint| hint.is_visible()) {
            described_by.push(hint.upcast_ref());
        }
        self.editable
            .update_relation(&[gtk::accessible::Relation::DescribedBy(&described_by)]);
        let nothing_to_save = self.rename
            && self.original.borrow().as_deref() == Some(name)
            && !self.picker.changed()
            && !membership_changed;
        self.submit
            .set_sensitive(problem.is_none() && unavailable.is_none() && !nothing_to_save);
    }
}

pub(super) struct ListNameDialog {
    pub(super) account: AccountId,
    pub(super) dialog: adw::Dialog,
    target: NameTarget,
    requested: Option<String>,
    requested_batch: Option<u64>,
    refresh_members_from_catalog: bool,
    members_picker: RefCell<Option<super::list_members_picker::MembersPicker>>,
    snapshot: RefCell<Option<Vec<String>>>,
    snapshot_presentations: RefCell<Option<Vec<Option<String>>>>,
    feedback: Option<(String, String)>,
    form: Rc<NameForm>,
}

impl ListNameDialog {
    fn new(
        account: AccountId,
        target: NameTarget,
        chat_names: Vec<(String, String)>,
        members: ListMembers,
        existing: Vec<String>,
        initial_color: Option<usize>,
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
            gettext("Save")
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
        let picker = ListColorPicker::new(initial_color);
        content.append(picker.widget());
        let chats_label = gtk::Label::builder()
            .label(gettext("Chats"))
            .xalign(0.0)
            .margin_top(8)
            .build();
        chats_label.add_css_class("heading");
        content.append(&chats_label);
        let members_box = gtk::ListBox::new();
        members_box.set_selection_mode(gtk::SelectionMode::None);
        members_box.add_css_class("boxed-list");
        let members_row = adw::ActionRow::builder()
            .title(gettext("Add chats and groups"))
            .activatable(true)
            .build();
        let arrow = gtk::Image::from_icon_name("go-next-symbolic");
        arrow.set_accessible_role(gtk::AccessibleRole::Presentation);
        members_row.add_suffix(&arrow);
        members_box.append(&members_row);
        content.append(&members_box);
        let tab_keys = gtk::EventControllerKey::new();
        tab_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let next = members_row.downgrade();
        let previous = entry.downgrade();
        tab_keys.connect_key_pressed(move |_, key, _, modifiers| {
            if modifiers.intersects(
                gtk::gdk::ModifierType::CONTROL_MASK
                    | gtk::gdk::ModifierType::ALT_MASK
                    | gtk::gdk::ModifierType::SUPER_MASK,
            ) {
                return gtk::glib::Propagation::Proceed;
            }
            let backwards = key == gtk::gdk::Key::ISO_Left_Tab
                || (key == gtk::gdk::Key::Tab
                    && modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK));
            if backwards {
                if let Some(entry) = previous.upgrade() {
                    entry.grab_focus();
                    return gtk::glib::Propagation::Stop;
                }
            } else if key == gtk::gdk::Key::Tab
                && let Some(row) = next.upgrade()
            {
                row.grab_focus();
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
        picker.widget().add_controller(tab_keys);
        let hint = if rename {
            None
        } else {
            let hint = gtk::Label::builder()
                .halign(gtk::Align::Start)
                .wrap(true)
                .xalign(0.0)
                .margin_start(12)
                .margin_end(12)
                .build();
            hint.add_css_class("caption");
            hint.add_css_class("dim-label");
            content.append(&hint);
            Some(hint)
        };
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&content)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scroll));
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
            picker,
            counter,
            message,
            hint,
            existing: RefCell::new(existing),
            unavailable: RefCell::new(None),
            original: RefCell::new(target.original_name().map(str::to_owned)),
            rename,
            feedback: RefCell::new(None),
            members: RefCell::new(members),
            members_row: members_row.clone(),
            chat_names: RefCell::new(chat_names),
        });
        form.refresh();
        let recoloured = Rc::downgrade(&form);
        form.picker.connect_selection_changed(move || {
            if let Some(form) = recoloured.upgrade() {
                form.refresh();
            }
        });
        let changed = Rc::downgrade(&form);
        entry.connect_changed(move |_| {
            if let Some(form) = changed.upgrade() {
                form.refresh();
            }
        });
        let member_dialog = dialog.downgrade();
        let member_sender = sender.clone();
        members_row.connect_activated(move |_| {
            send_action(&member_sender, &member_dialog, ListNameAction::OpenMembers);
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
        let submit_form = Rc::downgrade(&form);
        submit.connect_clicked(move |_| {
            let Some(form) = submit_form.upgrade() else {
                return;
            };
            send_action(
                &submit_sender,
                &submitted,
                ListNameAction::Submit {
                    name: submit_entry.text().to_string(),
                    color: form.picker.requested_color(),
                },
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
            requested_batch: None,
            refresh_members_from_catalog: rename,
            members_picker: RefCell::new(None),
            snapshot: RefCell::new(None),
            snapshot_presentations: RefCell::new(None),
            feedback: None,
            form,
        }
    }

    fn update(&self, existing: Vec<String>, unavailable: Option<String>) {
        self.form.entry.set_editable(self.requested.is_none());
        self.form.picker.set_sensitive(self.requested.is_none());
        self.form
            .members_row
            .set_sensitive(self.requested.is_none());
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
    fn list_selection_snapshot(&self, members: &ListMembers) -> Vec<String> {
        let mut chats: Vec<_> = self
            .chat_snapshots
            .iter()
            .filter(|chat| !chat.locked && super::lists::can_join_list(&chat.id))
            .collect();
        chats.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        let mut ids = Vec::new();
        for id in chats
            .into_iter()
            .map(|chat| chat.id.clone())
            .chain(members.selected())
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    fn list_selection_presentations(&self, snapshot: &[String]) -> Vec<Option<String>> {
        snapshot
            .iter()
            .map(|id| {
                self.chat_snapshots
                    .iter()
                    .find(|chat| {
                        chat.id == *id && !chat.locked && super::lists::can_join_list(&chat.id)
                    })
                    .map(|chat| chat.name.clone())
            })
            .collect()
    }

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
        if chat
            .as_ref()
            .is_some_and(|target| self.targeted_chat(target).is_none())
        {
            return;
        }
        let members = ListMembers::new(chat.iter().map(|target| target.chat.clone()));
        let dialog = ListNameDialog::new(
            self.active_account,
            NameTarget::Create(chat),
            self.list_chat_names(),
            members,
            self.taken_list_names(None),
            Some(default_list_color_choice(
                self.custom_lists.iter().flatten().map(|list| list.color),
            )),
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
        let initial_color = list_color_choice(list.color);
        let dialog = ListNameDialog::new(
            self.active_account,
            NameTarget::Rename {
                id: id.to_owned(),
                expected_name: list.name.clone(),
            },
            self.list_chat_names(),
            ListMembers::new(list.members.iter().cloned()),
            self.taken_list_names(Some(id)),
            initial_color,
            sender,
        );
        dialog.dialog.present(Some(&self.window));
        self.list_name_dialog = Some(dialog);
    }

    fn list_chat_names(&self) -> Vec<(String, String)> {
        self.chat_snapshots
            .iter()
            .map(|chat| (chat.id.clone(), chat.name.clone()))
            .collect()
    }

    pub(super) fn sync_list_name_dialog(&mut self) {
        if let Some(dialog) = &self.list_name_dialog {
            if dialog.refresh_members_from_catalog
                && dialog.requested.is_none()
                && let Some(list) = dialog.target.list_id().and_then(|id| self.known_list(id))
            {
                dialog
                    .form
                    .members
                    .borrow_mut()
                    .reconcile(list.members.iter().cloned());
                if let Some(picker) = dialog.members_picker.borrow().as_ref() {
                    picker.sync(&dialog.form.members.borrow());
                }
            }
            *dialog.form.chat_names.borrow_mut() = self.list_chat_names();
            let unavailable = self.list_name_unavailable(&dialog.target);
            let unavailable = dialog
                .requested
                .as_ref()
                .map(|_| {
                    if matches!(dialog.target, NameTarget::Create(_)) {
                        gettext("Creating…")
                    } else if dialog.target.original_name()
                        == Some(dialog.form.entry.text().as_str())
                        && !dialog.form.picker.changed()
                    {
                        gettext("Saving…")
                    } else {
                        gettext("Renaming…")
                    }
                })
                .or(unavailable);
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
            ListNameAction::OpenMembers => {
                if self.window.visible_dialog().as_ref() != Some(&dialog)
                    || open.requested.is_some()
                {
                    return;
                }
                let sender = sender.clone();
                let parent = dialog.downgrade();
                let name = open.form.entry.text();
                let color = open.form.picker.selected().and_then(|index| {
                    crate::model::list_color::LIST_COLOR_CHOICES
                        .get(index)
                        .and_then(|color| crate::model::list_color::list_color_slot(Some(*color)))
                });
                let snapshot = open
                    .snapshot
                    .borrow_mut()
                    .get_or_insert_with(|| {
                        self.list_selection_snapshot(&open.form.members.borrow())
                    })
                    .clone();
                *open.snapshot_presentations.borrow_mut() =
                    Some(self.list_selection_presentations(&snapshot));
                let picker = super::list_members_picker::present(
                    &self.window,
                    &self.chat_snapshots,
                    &open.form.members.borrow(),
                    &snapshot,
                    Some(name.as_str()),
                    color,
                    move |selection| {
                        send_action(&sender, &parent, ListNameAction::ApplyMembers(selection))
                    },
                );
                *open.members_picker.borrow_mut() = Some(picker);
            }
            ListNameAction::ApplyMembers(selection) => {
                for (id, selected) in selection {
                    open.form.members.borrow_mut().set(&id, selected);
                }
                open.form.refresh();
            }
            ListNameAction::Close => {
                let target = open.target.clone();
                self.list_name_dialog = None;
                if let Some(id) = target.list_id() {
                    self.focus_list_rename(id);
                }
            }
            ListNameAction::Submit { name, color } => {
                if open.requested.is_some()
                    || self.window.visible_dialog().as_ref() != Some(&dialog)
                {
                    return;
                }
                let target = open.target.clone();
                let (add, remove) = open.form.members.borrow().changes();
                let members = open.form.members.borrow().selected();
                let snapshot = open
                    .snapshot
                    .borrow_mut()
                    .get_or_insert_with(|| {
                        self.list_selection_snapshot(&open.form.members.borrow())
                    })
                    .clone();
                let presentations = open
                    .snapshot_presentations
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| self.list_selection_presentations(&snapshot));
                let name = list_name::normalized(&name).to_owned();
                if self.list_name_unavailable(&target).is_some() {
                    self.sync_list_name_dialog();
                    return;
                }
                if target.original_name() == Some(&name)
                    && color.is_none()
                    && add.is_empty()
                    && remove.is_empty()
                {
                    dialog.close();
                    return;
                }
                let taken = self.taken_list_names(target.list_id());
                if list_name::problem(&name, taken.iter().map(String::as_str)).is_some() {
                    self.sync_list_name_dialog();
                    return;
                }
                if self.backend.is_none() {
                    return;
                }
                match target {
                    NameTarget::Create(_) => {
                        let Some(id) = self.next_list_batch_id() else {
                            return;
                        };
                        self.start_list_creation_batch(
                            id,
                            name.clone(),
                            color,
                            members,
                            (snapshot, presentations),
                            sender,
                        );
                        self.list_creating = Some(name.clone());
                        if let Some(open) = self.list_name_dialog.as_mut() {
                            open.requested = Some(name);
                            open.requested_batch = Some(id);
                            open.feedback = None;
                        }
                        self.sync_list_name_dialog();
                        self.sync_list_manager(sender);
                    }
                    NameTarget::Rename { id, expected_name } => {
                        let Some(batch_id) = self.next_list_batch_id() else {
                            return;
                        };
                        self.start_list_edit_batch(
                            batch_id,
                            super::list_batch_flow::ListEdit {
                                list: id,
                                old_name: expected_name,
                                name: name.clone(),
                                color,
                                add,
                                remove,
                            },
                            (snapshot, presentations),
                            sender,
                        );
                        if let Some(open) = self.list_name_dialog.as_mut() {
                            open.requested = Some(name);
                            open.requested_batch = Some(batch_id);
                            open.feedback = None;
                        }
                        self.sync_list_name_dialog();
                    }
                }
            }
        }
    }

    pub(super) fn finish_list_name_batch(
        &mut self,
        batch_id: u64,
        feedback: (String, String),
        retryable: bool,
        refresh_members: bool,
        confirmed_name: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        let (message, details) = feedback;
        if let Some(open) = self
            .list_name_dialog
            .as_mut()
            .filter(|open| open.requested_batch == Some(batch_id))
        {
            open.requested = None;
            open.requested_batch = None;
            open.snapshot.borrow_mut().take();
            open.snapshot_presentations.borrow_mut().take();
            if retryable {
                if let Some(name) = confirmed_name
                    && let NameTarget::Rename { expected_name, .. } = &mut open.target
                {
                    *expected_name = Some(name.clone());
                    *open.form.original.borrow_mut() = Some(name);
                    open.form.picker.accept_selection();
                }
                open.refresh_members_from_catalog = open.target.list_id().is_some();
                if refresh_members {
                    open.form.members.borrow_mut().discard_choices();
                }
                let name = open.form.entry.text().to_string();
                open.feedback = Some((name, message.clone()));
                self.sync_list_name_dialog();
                if !details.is_empty() {
                    self.show_list_batch_details(batch_id, &message, &details, true, sender);
                }
                return;
            }
            open.dialog.close();
        }
        if details.is_empty() {
            self.show_list_name_message(message);
        } else {
            self.show_list_batch_details(batch_id, &message, &details, false, sender);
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
        let colour_only = list_name == name;
        let message = match outcome {
            Confirmed if colour_only => gettext("Updated “{list}”").replace("{list}", name),
            Confirmed => gettext("Renamed “{list}”").replace("{list}", name),
            NameTaken => gettext("A list named “{list}” already exists.").replace("{list}", name),
            Unavailable if colour_only => {
                gettext("Couldn’t update “{list}”. Check that the list is available.")
                    .replace("{list}", list_name)
            }
            Unavailable => gettext("Couldn’t rename “{list}”. Check that the list is available.")
                .replace("{list}", list_name),
            Rejected | Conflict if colour_only => {
                gettext("Couldn’t update “{list}”. Try again.").replace("{list}", list_name)
            }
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
            "The synced list for “{list}” does not match the requested list. Check your lists before trying again.",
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
        .max_width_chars(28)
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
            "The synced list for “Sunday” does not match the requested list. Check your lists before trying again."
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
