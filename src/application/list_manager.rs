use super::{Input, NativeApplication, sidebar::list_display_name};
use crate::{
    account::AccountId,
    backend::Command,
    i18n::{gettext, ngettext},
    model::{CustomChatList, ListChangeOutcome},
};
use adw::prelude::*;
use relm4::{ComponentSender, adw, gtk};

#[derive(Debug)]
pub enum ListManagerAction {
    Close,
    Refresh,
    ConfirmDelete(String),
    Delete { id: String, displayed_name: String },
}

#[derive(PartialEq, Eq)]
struct ListRow {
    id: String,
    name: String,
    count: usize,
    deleting: bool,
    membership_pending: bool,
}

type RenderedCatalogue = (bool, Option<Vec<ListRow>>);

pub(super) struct ListManager {
    account: AccountId,
    dialog: adw::Dialog,
    origin: gtk::MenuButton,
    body: gtk::Box,
    error: adw::Banner,
    rendered: Option<RenderedCatalogue>,
}

fn delete_enabled(list: &CustomChatList) -> bool {
    list.editable
        && !list.pending_delete
        && list.pending.is_empty()
        && list.pending_removal.is_empty()
}

fn send_action(
    sender: &ComponentSender<NativeApplication>,
    dialog: &gtk::glib::WeakRef<adw::Dialog>,
    action: ListManagerAction,
) {
    sender.input(Input::ListManagerAction(dialog.clone().into(), action));
}

impl ListManager {
    fn new(
        account: AccountId,
        origin: gtk::MenuButton,
        sender: &ComponentSender<NativeApplication>,
    ) -> Self {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let error = adw::Banner::new("");
        error.set_use_markup(false);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&error);
        content.append(&body);
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .title(gettext("Lists"))
            .content_width(400)
            .content_height(560)
            .child(&toolbar)
            .build();
        let close_sender = sender.clone();
        dialog.connect_closed(move |dialog| {
            close_sender.input(Input::ListManagerAction(
                dialog.downgrade().into(),
                ListManagerAction::Close,
            ));
        });
        Self {
            account,
            dialog,
            origin,
            body,
            error,
            rendered: None,
        }
    }

    fn sync(
        &mut self,
        catalogue: Option<&[CustomChatList]>,
        connected: bool,
        sender: &ComponentSender<NativeApplication>,
    ) {
        let rows = catalogue.map(|lists| {
            let mut lists: Vec<_> = lists.iter().filter(|list| list.editable).collect();
            lists.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
            lists
                .into_iter()
                .map(|list| ListRow {
                    id: list.id.clone(),
                    name: list_display_name(list.name.as_deref()),
                    count: list.members.len(),
                    deleting: list.pending_delete,
                    membership_pending: !list.pending.is_empty()
                        || !list.pending_removal.is_empty(),
                })
                .collect::<Vec<_>>()
        });
        if self
            .rendered
            .as_ref()
            .is_some_and(|(was_connected, previous)| {
                *was_connected == connected && previous == &rows
            })
        {
            return;
        }
        while let Some(child) = self.body.first_child() {
            self.body.remove(&child);
        }
        if let Some(rows) = rows.as_ref().filter(|rows| !rows.is_empty()) {
            self.body.append(&self.list_view(rows, connected, sender));
        } else {
            self.body
                .append(&self.status_page(rows.is_some(), connected, sender));
        }
        self.rendered = Some((connected, rows));
    }

    fn status_page(
        &self,
        empty: bool,
        connected: bool,
        sender: &ComponentSender<NativeApplication>,
    ) -> adw::StatusPage {
        let status = adw::StatusPage::builder().vexpand(true).build();
        status.add_css_class("compact");
        if empty {
            status.set_icon_name(Some("view-list-bullet-symbolic"));
            status.set_title(&gettext("No custom lists"));
            status.set_description(Some(&gettext(
                "Lists you create in WhatsApp on your phone will show up here.",
            )));
        } else {
            status.set_icon_name(Some("dialog-warning-symbolic"));
            status.set_title(&gettext("Lists unavailable"));
            status.set_description(Some(&gettext(
                "ZapTide couldn’t read lists from this account. Lists on your phone are not changed.",
            )));
            let retry = gtk::Button::with_label(&gettext("Try again"));
            retry.set_halign(gtk::Align::Center);
            retry.set_sensitive(connected);
            retry.add_css_class("suggested-action");
            retry.add_css_class("pill");
            let sender = sender.clone();
            let dialog = self.dialog.downgrade();
            retry.connect_clicked(move |_| {
                send_action(&sender, &dialog, ListManagerAction::Refresh)
            });
            status.set_child(Some(&retry));
        }
        status
    }

    fn list_view(
        &self,
        rows: &[ListRow],
        connected: bool,
        sender: &ComponentSender<NativeApplication>,
    ) -> gtk::ScrolledWindow {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(4);
        content.set_margin_bottom(12);
        content.set_margin_start(12);
        content.set_margin_end(12);
        let notice = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        notice.add_css_class("card");
        let hint = gtk::Image::from_icon_name("dialog-information-symbolic");
        hint.add_css_class("dim-label");
        hint.set_margin_start(12);
        let message = gtk::Label::new(Some(&gettext("Lists from your phone stay in sync.")));
        message.set_wrap(true);
        message.set_margin_top(10);
        message.set_margin_bottom(10);
        message.set_margin_end(12);
        notice.append(&hint);
        notice.append(&message);
        content.append(&notice);
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.add_css_class("boxed-list");
        for row in rows {
            let count = ngettext("{count} chat", "{count} chats", row.count)
                .replace("{count}", &row.count.to_string());
            let status = if row.deleting {
                Some(gettext("Waiting for deletion to sync…"))
            } else if row.membership_pending {
                Some(gettext("Waiting for list changes to sync…"))
            } else {
                None
            };
            let subtitle = match status {
                Some(status) => format!("{count}\n{status}"),
                None => count,
            };
            let entry = adw::ActionRow::builder()
                .title(&row.name)
                .subtitle(&subtitle)
                .use_markup(false)
                .build();
            entry.set_focusable(false);
            let dot = gtk::Image::from_icon_name("media-record-symbolic");
            dot.set_pixel_size(12);
            dot.add_css_class("dim-label");
            entry.add_prefix(&dot);
            if row.deleting || row.membership_pending {
                entry
                    .upcast_ref::<gtk::Widget>()
                    .update_state(&[gtk::accessible::State::Busy(true)]);
                let spinner = adw::Spinner::new();
                spinner.set_valign(gtk::Align::Center);
                entry.add_suffix(&spinner);
            } else {
                let delete = gtk::Button::from_icon_name("user-trash-symbolic");
                delete.set_valign(gtk::Align::Center);
                delete.set_sensitive(connected);
                delete.add_css_class("flat");
                let label = gettext("Delete “{list}”").replace("{list}", &row.name);
                delete.set_tooltip_text(Some(&label));
                delete.update_property(&[gtk::accessible::Property::Label(&label)]);
                delete.update_relation(&[gtk::accessible::Relation::DescribedBy(&[
                    message.upcast_ref()
                ])]);
                let dialog = self.dialog.downgrade();
                let sender = sender.clone();
                let id = row.id.clone();
                delete.connect_clicked(move |_| {
                    send_action(
                        &sender,
                        &dialog,
                        ListManagerAction::ConfirmDelete(id.clone()),
                    );
                });
                entry.add_suffix(&delete);
            }
            list.append(&entry);
        }
        content.append(&list);
        gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build()
    }
}

impl NativeApplication {
    pub(super) fn open_list_manager(
        &mut self,
        account: AccountId,
        origin: gtk::MenuButton,
        sender: &ComponentSender<Self>,
    ) {
        if account != self.active_account || self.list_manager.is_some() {
            return;
        }
        origin.popdown();
        origin.grab_focus();
        let mut manager = ListManager::new(account, origin, sender);
        manager.sync(
            self.custom_lists.as_deref(),
            self.link.is_connected(),
            sender,
        );
        manager.dialog.present(Some(&self.window));
        self.list_manager = Some(manager);
    }

    pub(super) fn sync_list_manager(&mut self, sender: &ComponentSender<Self>) {
        if let Some(manager) = self.list_manager.as_mut() {
            manager.sync(
                self.custom_lists.as_deref(),
                self.link.is_connected(),
                sender,
            );
        }
    }

    pub(super) fn handle_list_manager_action(
        &mut self,
        dialog: adw::Dialog,
        action: ListManagerAction,
        sender: &ComponentSender<Self>,
    ) {
        let Some(manager) = self
            .list_manager
            .as_ref()
            .filter(|manager| manager.account == self.active_account && manager.dialog == dialog)
        else {
            return;
        };
        if matches!(action, ListManagerAction::Close) {
            let origin = manager.origin.clone();
            self.list_manager = None;
            if self.window.visible_dialog().is_none() {
                origin.grab_focus();
            }
            return;
        }
        if !self.link.is_connected() {
            return;
        }
        match action {
            ListManagerAction::Refresh => {
                if let Some(backend) = &self.backend {
                    backend.send(Command::RefreshCustomLists);
                }
            }
            ListManagerAction::ConfirmDelete(id) => {
                if self.window.visible_dialog().as_ref() != Some(&dialog) {
                    return;
                }
                let Some(list) = self.deletable_list(&id) else {
                    return;
                };
                let displayed_name = list_display_name(list.name.as_deref());
                let alert = adw::AlertDialog::new(
                    Some(&gettext("Delete “{list}”?").replace("{list}", &displayed_name)),
                    Some(&gettext(
                        "The list is removed from all your devices. Your chats and groups are not deleted.",
                    )),
                );
                alert.add_responses(&[
                    ("cancel", &gettext("Cancel")),
                    ("delete", &gettext("Delete")),
                ]);
                alert.set_close_response("cancel");
                alert.set_default_response(Some("cancel"));
                alert.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
                let sender = sender.clone();
                let dialog = dialog.downgrade();
                alert.connect_response(None, move |_, response| {
                    if response == "delete" {
                        send_action(
                            &sender,
                            &dialog,
                            ListManagerAction::Delete {
                                id: id.clone(),
                                displayed_name: displayed_name.clone(),
                            },
                        );
                    }
                });
                alert.present(Some(&self.window));
            }
            ListManagerAction::Delete { id, displayed_name } => {
                if self
                    .deletable_list(&id)
                    .is_none_or(|list| list_display_name(list.name.as_deref()) != displayed_name)
                {
                    self.show_list_deletion_outcome(
                        Some(&displayed_name),
                        ListChangeOutcome::Unavailable,
                    );
                    return;
                }
                manager.error.set_revealed(false);
                if let Some(backend) = &self.backend {
                    backend.send(Command::DeleteList {
                        list: id,
                        list_name: displayed_name,
                    });
                }
            }
            ListManagerAction::Close => unreachable!(),
        }
    }

    fn deletable_list(&self, id: &str) -> Option<&CustomChatList> {
        self.custom_lists
            .as_ref()?
            .iter()
            .find(|list| list.id == id && delete_enabled(list))
    }

    pub(super) fn show_list_deletion_outcome(
        &mut self,
        list_name: Option<&str>,
        outcome: ListChangeOutcome,
    ) {
        let name = list_display_name(list_name);
        let message = match outcome {
            ListChangeOutcome::Confirmed => gettext("“{list}” is no longer in your lists"),
            ListChangeOutcome::Rejected => gettext("Could not delete “{list}”"),
            ListChangeOutcome::Unavailable => {
                gettext("Could not delete “{list}”: the list is unavailable")
            }
        }
        .replace("{list}", &name);
        if let Some(manager) = &self.list_manager {
            manager.error.set_title(&message);
            manager.error.set_revealed(true);
            manager
                .body
                .announce(&message, gtk::AccessibleAnnouncementPriority::Low);
        } else {
            self.present_list_change_toast(message);
        }
    }
}
