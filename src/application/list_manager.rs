use super::{Input, NativeApplication, sidebar::list_display_name};
use crate::{
    account::AccountId,
    backend::Command,
    i18n::{gettext, ngettext, pgettext},
    model::{CustomChatList, ListChangeOutcome},
};
use adw::prelude::*;
use relm4::{ComponentSender, adw, gtk};

#[derive(Debug)]
pub enum ListManagerAction {
    Close,
    Refresh,
    ConfirmDelete(String),
    Delete {
        id: String,
        confirmed_name: Option<String>,
    },
    NewList,
    RefreshFinished(bool),
}

#[derive(PartialEq, Eq)]
struct ListRow {
    id: String,
    name: String,
    count: usize,
    deleting: bool,
    membership_pending: bool,
}

/// Whether the account is connected, the name being created and the rows.
type RenderedCatalogue = (bool, Option<String>, Option<Vec<ListRow>>);

pub(super) struct ListManager {
    account: AccountId,
    dialog: adw::Dialog,
    origin: gtk::MenuButton,
    body: gtk::Box,
    error: adw::Banner,
    toasts: adw::ToastOverlay,
    toast: Option<adw::Toast>,
    refresh_status: gtk::Label,
    refreshing: bool,
    close: gtk::Button,
    retry: Option<gtk::Button>,
    new_list: Option<gtk::Widget>,
    delete_buttons: Vec<(usize, gtk::Button)>,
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
        let refresh_status = gtk::Label::builder()
            .visible(false)
            .wrap(true)
            .margin_top(8)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&error);
        content.append(&refresh_status);
        content.append(&body);
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        header.set_show_end_title_buttons(false);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("circular");
        let close_label = gettext("Close");
        close.set_tooltip_text(Some(&close_label));
        close.update_property(&[gtk::accessible::Property::Label(&close_label)]);
        header.pack_end(&close);
        toolbar.add_top_bar(&header);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&content));
        toolbar.set_content(Some(&toasts));
        let dialog = adw::Dialog::builder()
            .title(gettext("Lists"))
            .content_width(400)
            .content_height(560)
            .child(&toolbar)
            .build();
        let close_dialog = dialog.downgrade();
        close.connect_clicked(move |_| {
            if let Some(dialog) = close_dialog.upgrade() {
                dialog.close();
            }
        });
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
            toasts,
            toast: None,
            refresh_status,
            refreshing: false,
            close,
            retry: None,
            new_list: None,
            delete_buttons: Vec::new(),
            rendered: None,
        }
    }

    fn sync(
        &mut self,
        catalogue: Option<&[CustomChatList]>,
        connected: bool,
        creating: Option<&str>,
        sender: &ComponentSender<NativeApplication>,
    ) {
        let creating = creating.map(str::to_owned);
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
            .is_some_and(|(was_connected, was_creating, previous)| {
                *was_connected == connected && *was_creating == creating && previous == &rows
            })
        {
            return;
        }
        let focus = self.dialog.focus();
        let focused_row = self.rendered.as_ref().and_then(|(_, _, rows)| {
            let rows = rows.as_ref()?;
            let (index, _) = self
                .delete_buttons
                .iter()
                .find(|(_, button)| focus.as_ref() == Some(button.upcast_ref()))?;
            Some((*index, rows[*index].id.clone()))
        });
        let retry_focused = self
            .retry
            .as_ref()
            .is_some_and(|button| focus.as_ref() == Some(button.upcast_ref()));
        let new_list_focused = self.new_list.as_ref().is_some_and(|button| {
            focus
                .as_ref()
                .is_some_and(|focus| focus == button || focus.is_ancestor(button))
        });
        self.retry = None;
        self.new_list = None;
        self.delete_buttons.clear();
        let previous = self.body.first_child();
        let can_create = connected && rows.is_some() && creating.is_none();
        if let Some(rows) = rows
            .as_ref()
            .filter(|rows| !rows.is_empty() || creating.is_some())
        {
            let view = self.list_view(rows, connected, creating.as_deref(), can_create, sender);
            self.body.append(&view);
        } else {
            let status = self.status_page(rows.is_some(), connected, can_create, sender);
            self.body.append(&status);
        }
        if new_list_focused {
            let target = self
                .new_list
                .as_ref()
                .filter(|button| button.is_sensitive())
                .map_or(self.close.upcast_ref::<gtk::Widget>(), |button| button);
            target.grab_focus();
        } else if focused_row.is_some() || retry_focused {
            let (previous_index, surviving_index) = focused_row.map_or((0, None), |(index, id)| {
                (
                    index,
                    rows.as_ref()
                        .and_then(|rows| rows.iter().position(|row| row.id == id)),
                )
            });
            let index = surviving_index.unwrap_or(previous_index);
            let target = self
                .delete_buttons
                .iter()
                .find(|(i, _)| *i >= index)
                .or_else(|| self.delete_buttons.last())
                .map(|(_, button)| button)
                .or_else(|| self.retry.as_ref().filter(|button| button.is_sensitive()))
                .unwrap_or(&self.close);
            target.grab_focus();
        }
        // Transfer focus before unparenting the widget that currently owns it.
        if let Some(previous) = previous {
            self.body.remove(&previous);
        }
        self.rendered = Some((connected, creating, rows));
    }

    fn status_page(
        &mut self,
        empty: bool,
        connected: bool,
        can_create: bool,
        sender: &ComponentSender<NativeApplication>,
    ) -> adw::StatusPage {
        let status = adw::StatusPage::builder().vexpand(true).build();
        status.add_css_class("compact");
        if empty {
            status.set_icon_name(Some("view-list-bullet-symbolic"));
            status.set_title(&gettext("No custom lists"));
            status.set_description(Some(&gettext(
                "Create a list to organize your chats. Lists from your phone appear here too.",
            )));
            let create = gtk::Button::with_label(&gettext("New list"));
            create.set_halign(gtk::Align::Center);
            create.set_sensitive(can_create);
            create.add_css_class("suggested-action");
            create.add_css_class("pill");
            let sender = sender.clone();
            let dialog = self.dialog.downgrade();
            create.connect_clicked(move |_| {
                send_action(&sender, &dialog, ListManagerAction::NewList)
            });
            status.set_child(Some(&create));
            self.new_list = Some(create.upcast());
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
            retry.update_relation(&[gtk::accessible::Relation::DescribedBy(&[self
                .refresh_status
                .upcast_ref()])]);
            retry.update_state(&[gtk::accessible::State::Busy(self.refreshing)]);
            let sender = sender.clone();
            let dialog = self.dialog.downgrade();
            retry.connect_clicked(move |_| {
                send_action(&sender, &dialog, ListManagerAction::Refresh)
            });
            status.set_child(Some(&retry));
            self.retry = Some(retry);
        }
        status
    }

    fn list_view(
        &mut self,
        rows: &[ListRow],
        connected: bool,
        creating: Option<&str>,
        can_create: bool,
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
        for (index, row) in rows.iter().enumerate() {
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
                if connected {
                    self.delete_buttons.push((index, delete));
                }
            }
            list.append(&entry);
        }
        if let Some(name) = creating {
            let entry = adw::ActionRow::builder()
                .title(name)
                .subtitle(gettext("Creating…"))
                .use_markup(false)
                .build();
            entry.set_focusable(false);
            entry
                .upcast_ref::<gtk::Widget>()
                .update_state(&[gtk::accessible::State::Busy(true)]);
            let spinner = adw::Spinner::new();
            spinner.set_valign(gtk::Align::Center);
            entry.add_prefix(&spinner);
            list.append(&entry);
        }
        let new_list = adw::ButtonRow::builder()
            .title(gettext("New list"))
            .start_icon_name("list-add-symbolic")
            .sensitive(can_create)
            .build();
        new_list.add_css_class("suggested-action");
        let sender = sender.clone();
        let dialog = self.dialog.downgrade();
        new_list
            .connect_activated(move |_| send_action(&sender, &dialog, ListManagerAction::NewList));
        list.append(&new_list);
        self.new_list = Some(new_list.upcast());
        content.append(&list);
        gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build()
    }

    fn set_refresh_status(&mut self, result: Option<bool>) {
        self.refreshing = result.is_none();
        let message = match result {
            None => gettext("Checking lists on this device…"),
            Some(true) => gettext("Checked lists on this device"),
            Some(false) => gettext("Could not check lists on this device"),
        };
        self.refresh_status.set_label(&message);
        self.refresh_status.set_visible(true);
        if let Some(retry) = &self.retry {
            retry.update_state(&[gtk::accessible::State::Busy(self.refreshing)]);
        }
        self.refresh_status
            .announce(&message, gtk::AccessibleAnnouncementPriority::Low);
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
            self.list_creating.as_deref(),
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
                self.list_creating.as_deref(),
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
            .as_mut()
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
        if let ListManagerAction::RefreshFinished(synced) = action {
            manager.set_refresh_status(Some(synced));
            return;
        }
        if !self.link.is_connected() {
            return;
        }
        match action {
            ListManagerAction::Refresh => {
                if manager.refreshing {
                    return;
                }
                let (reply, mut result) = tokio::sync::mpsc::channel(1);
                if let Some(backend) = &self.backend {
                    manager.set_refresh_status(None);
                    backend.send(Command::RefreshCustomLists { reply });
                    let sender = sender.clone();
                    let dialog = dialog.downgrade();
                    relm4::spawn_local(async move {
                        let synced = tokio::select! {
                            result = result.recv() => result.unwrap_or(false),
                            () = gtk::glib::timeout_future_seconds(5) => false,
                        };
                        send_action(&sender, &dialog, ListManagerAction::RefreshFinished(synced));
                    });
                } else {
                    manager.set_refresh_status(Some(false));
                }
            }
            ListManagerAction::ConfirmDelete(id) => {
                if self.window.visible_dialog().as_ref() != Some(&dialog) {
                    return;
                }
                let Some(list) = self.deletable_list(&id) else {
                    return;
                };
                let confirmed_name = list.name.clone();
                let displayed_name = list_display_name(confirmed_name.as_deref());
                let alert = adw::AlertDialog::new(
                    Some(&gettext("Delete “{list}”?").replace("{list}", &displayed_name)),
                    Some(&gettext(
                        "The list is removed from all your devices. Your chats and groups are not deleted.",
                    )),
                );
                alert.add_responses(&[
                    ("cancel", &gettext("Cancel")),
                    ("delete", &pgettext("custom-list-delete", "Delete")),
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
                                confirmed_name: confirmed_name.clone(),
                            },
                        );
                    }
                });
                alert.present(Some(&self.window));
            }
            ListManagerAction::Delete { id, confirmed_name } => {
                let displayed_name = list_display_name(confirmed_name.as_deref());
                if self
                    .deletable_list(&id)
                    .is_none_or(|list| list.name != confirmed_name)
                {
                    self.show_list_deletion_outcome(
                        Some(&displayed_name),
                        ListChangeOutcome::Unavailable,
                    );
                    return;
                }
                if let Some(manager) = &self.list_manager {
                    manager.error.set_revealed(false);
                }
                if let Some(backend) = &self.backend {
                    backend.send(Command::DeleteList {
                        list: id,
                        list_name: displayed_name,
                        confirmed_name,
                    });
                }
            }
            ListManagerAction::NewList => self.open_list_name_dialog(None, sender),
            ListManagerAction::Close | ListManagerAction::RefreshFinished(_) => unreachable!(),
        }
    }

    fn deletable_list(&self, id: &str) -> Option<&CustomChatList> {
        self.custom_lists
            .as_ref()?
            .iter()
            .find(|list| list.id == id && delete_enabled(list))
    }

    /// In the Lists dialog when it is open, where a toast stays with the list
    /// it is about; in the window otherwise.
    pub(super) fn show_list_creation_message(&mut self, message: String) {
        let toast = super::list_name_dialog::creation_toast(&message);
        let Some(manager) = self.list_manager.as_mut() else {
            self.present_list_toast(toast);
            if let Some(content) = self.window.content() {
                content.announce(&message, gtk::AccessibleAnnouncementPriority::Low);
            }
            return;
        };
        if let Some(previous) = manager.toast.take() {
            previous.dismiss();
        }
        manager.toasts.add_toast(toast.clone());
        manager.toast = Some(toast);
        manager
            .body
            .announce(&message, gtk::AccessibleAnnouncementPriority::Low);
    }

    pub(super) fn show_list_deletion_outcome(
        &mut self,
        list_name: Option<&str>,
        outcome: ListChangeOutcome,
    ) {
        let name = list_display_name(list_name);
        let message = match outcome {
            ListChangeOutcome::Confirmed => gettext("“{list}” is no longer in your lists"),
            ListChangeOutcome::Rejected
            | ListChangeOutcome::NameTaken
            | ListChangeOutcome::Conflict => gettext("Could not delete “{list}”"),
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
