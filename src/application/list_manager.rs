use super::{Input, NativeApplication, sidebar::list_display_name};
use crate::{
    account::AccountId,
    backend::{Command, ListRefreshOutcome},
    i18n::{gettext, ngettext, pgettext},
    model::{CustomChatList, ListChangeOutcome},
};
use adw::prelude::*;
use relm4::{ComponentSender, adw, gtk};

#[derive(Debug)]
pub enum ListManagerAction {
    Close,
    FocusAnchorLost,
    ViewLastResults,
    Refresh,
    Rename(String),
    ConfirmDelete(String),
    Delete {
        id: String,
        confirmed_name: Option<String>,
    },
    NewList,
    RefreshFinished(ListRefreshOutcome),
}

#[derive(Debug)]
pub enum ListResultsAction {
    View(u64, usize),
    Discard(u64),
}

#[derive(PartialEq, Eq)]
struct ListRow {
    id: String,
    name: String,
    slot: Option<u8>,
    count: usize,
    deleting: bool,
    renaming: bool,
    can_rename: bool,
    membership_pending: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowAction {
    Rename,
    Delete,
}

#[derive(PartialEq, Eq)]
struct RenderedCatalogue {
    connected: bool,
    updating: bool,
    creating: Option<String>,
    rows: Option<Vec<ListRow>>,
}

pub(super) struct ListManager {
    account: AccountId,
    dialog: adw::Dialog,
    origin: gtk::Widget,
    body: gtk::Box,
    error: adw::Banner,
    toasts: adw::ToastOverlay,
    toast: Option<adw::Toast>,
    refresh_status: gtk::Label,
    refreshing: bool,
    focus_anchor: gtk::Box,
    results: gtk::Button,
    return_to_rename: Option<String>,
    retry: Option<gtk::Button>,
    new_list: Option<gtk::Widget>,
    row_buttons: Vec<(usize, RowAction, gtk::Button)>,
    rendered: Option<RenderedCatalogue>,
}

fn delete_enabled(list: &CustomChatList) -> bool {
    list.editable
        && !list.pending_delete
        && list.pending_rename.is_none()
        && list.pending.is_empty()
        && list.pending_removal.is_empty()
}

pub(super) fn rename_enabled(list: &CustomChatList) -> bool {
    list.editable
        && !list.pending_delete
        && list.pending_rename.is_none()
        && !list.pending_creation_add
}

fn send_action(
    sender: &ComponentSender<NativeApplication>,
    dialog: &gtk::glib::WeakRef<adw::Dialog>,
    action: ListManagerAction,
) {
    sender.input(Input::ListManagerAction(dialog.clone().into(), action));
}

#[cfg(test)]
thread_local! {
    static LIST_ANNOUNCEMENTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(super) fn take_list_announcements() -> Vec<String> {
    LIST_ANNOUNCEMENTS.with_borrow_mut(std::mem::take)
}

pub(super) fn announce_list_status(widget: &gtk::Widget, message: &str) {
    #[cfg(test)]
    LIST_ANNOUNCEMENTS.with_borrow_mut(|messages| messages.push(message.to_owned()));
    widget.announce(message, gtk::AccessibleAnnouncementPriority::Low);
}

impl ListManager {
    fn new(
        account: AccountId,
        origin: gtk::Widget,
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
        let results = gtk::Button::with_label(&gettext("View Last Results"));
        results.set_visible(false);
        header.pack_start(&results);
        let focus_anchor = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let title = gtk::Label::new(Some(&gettext("Lists")));
        title.add_css_class("title");
        focus_anchor.append(&title);
        focus_anchor.set_accessible_role(gtk::AccessibleRole::Heading);
        focus_anchor.update_property(&[gtk::accessible::Property::Label(&gettext("Lists"))]);
        focus_anchor.set_focusable(true);
        header.set_title_widget(Some(&focus_anchor));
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
        let focus_dialog = dialog.downgrade();
        let focus_sender = sender.clone();
        focus_anchor.connect_has_focus_notify(move |anchor| {
            if !anchor.has_focus() {
                send_action(
                    &focus_sender,
                    &focus_dialog,
                    ListManagerAction::FocusAnchorLost,
                );
            }
        });
        let close_sender = sender.clone();
        let results_sender = sender.clone();
        let results_dialog = dialog.downgrade();
        results.connect_clicked(move |_| {
            send_action(
                &results_sender,
                &results_dialog,
                ListManagerAction::ViewLastResults,
            );
        });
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
            focus_anchor,
            results,
            return_to_rename: None,
            retry: None,
            new_list: None,
            row_buttons: Vec::new(),
            rendered: None,
        }
    }

    fn sync(
        &mut self,
        catalogue: Option<&[CustomChatList]>,
        connected: bool,
        updating: bool,
        creating: Option<&str>,
        is_foreground: bool,
        sender: &ComponentSender<NativeApplication>,
    ) {
        let creating = creating.map(str::to_owned);
        let rows = catalogue.map(|lists| {
            lists
                .iter()
                .filter(|list| list.editable)
                .map(|list| ListRow {
                    id: list.id.clone(),
                    name: list_display_name(list.name.as_deref()),
                    slot: crate::model::list_color::list_color_slot(list.color),
                    count: list.members.len(),
                    deleting: list.pending_delete,
                    renaming: list.pending_rename.is_some(),
                    can_rename: rename_enabled(list),
                    membership_pending: !list.pending.is_empty()
                        || !list.pending_removal.is_empty(),
                })
                .collect::<Vec<_>>()
        });
        let updating = updating && rows.is_none();
        let next = RenderedCatalogue {
            connected,
            updating,
            creating,
            rows,
        };
        if self.rendered.as_ref() == Some(&next) {
            return;
        }
        let RenderedCatalogue { rows, creating, .. } = &next;
        let was_updating = self
            .rendered
            .as_ref()
            .is_some_and(|previous| previous.updating);
        if updating && !was_updating {
            self.error.set_revealed(false);
            self.refresh_status.set_visible(false);
            self.refreshing = false;
        }
        let focus = is_foreground.then(|| self.dialog.focus()).flatten();
        let focused_row = self.rendered.as_ref().and_then(|previous| {
            let rows = previous.rows.as_ref()?;
            let (index, action, _) = self
                .row_buttons
                .iter()
                .find(|(_, _, button)| focus.as_ref() == Some(button.upcast_ref()))?;
            Some((*index, *action, rows[*index].id.clone()))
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
        self.row_buttons.clear();
        let previous = self.body.first_child();
        let can_create = connected && rows.is_some() && creating.is_none();
        if let Some(rows) = rows
            .as_ref()
            .filter(|rows| !rows.is_empty() || creating.is_some())
        {
            let view = self.list_view(rows, connected, creating.as_deref(), can_create, sender);
            self.body.append(&view);
        } else {
            let status = self.status_page(rows.is_some(), connected, can_create, updating, sender);
            if updating && self.rendered.is_none() {
                let announced = std::cell::Cell::new(false);
                status.connect_map(move |status| {
                    if !announced.replace(true) {
                        announce_list_status(status.upcast_ref(), &status.title());
                    }
                });
            }
            self.body.append(&status);
            if is_foreground
                && self.rendered.is_some()
                && updating != was_updating
                && rows.is_none()
            {
                announce_list_status(status.upcast_ref(), &status.title());
            }
        }
        let deferred_rename = focus
            .as_ref()
            .is_some_and(|widget| widget == &self.focus_anchor)
            .then(|| self.return_to_rename.take())
            .flatten();
        if let Some(id) = deferred_rename.or_else(|| {
            focused_row
                .as_ref()
                .and_then(|(_, action, id)| (*action == RowAction::Rename).then(|| id.clone()))
        }) {
            let (target, pending) = self.rename_focus_target(rows.as_deref(), &id);
            self.focus_rename_target(id, target, connected && pending);
        } else if new_list_focused {
            let target = self
                .new_list
                .as_ref()
                .filter(|button| button.is_sensitive())
                .map_or(self.focus_anchor.upcast_ref::<gtk::Widget>(), |button| {
                    button
                });
            target.grab_focus();
        } else if focused_row.is_some() || retry_focused {
            let (index, action) =
                focused_row.map_or((0, RowAction::Delete), |(old, action, id)| {
                    let index = rows
                        .as_ref()
                        .and_then(|rows| rows.iter().position(|row| row.id == id));
                    (index.unwrap_or(old), action)
                });
            self.focus_row_action(index, action);
        }
        // Transfer focus before unparenting the widget that currently owns it.
        if let Some(previous) = previous {
            self.body.remove(&previous);
        }
        if is_foreground && was_updating && rows.as_ref().is_some_and(|rows| !rows.is_empty()) {
            announce_list_status(self.body.upcast_ref(), &gettext("Lists updated"));
        }
        self.rendered = Some(next);
    }

    fn focus_row_action(&self, index: usize, action: RowAction) {
        let buttons = || {
            self.row_buttons
                .iter()
                .filter(|(_, kind, button)| *kind == action && button.is_sensitive())
        };
        let target = buttons()
            .find(|(i, _, _)| *i >= index)
            .or_else(|| buttons().next_back())
            .map(|(_, _, button)| button.upcast_ref::<gtk::Widget>())
            .or_else(|| {
                self.retry
                    .as_ref()
                    .filter(|button| button.is_sensitive())
                    .map(|button| button.upcast_ref())
            })
            .unwrap_or(self.focus_anchor.upcast_ref());
        target.grab_focus();
    }

    fn rename_focus_target(&self, rows: Option<&[ListRow]>, id: &str) -> (gtk::Widget, bool) {
        let Some((index, row)) =
            rows.and_then(|rows| rows.iter().enumerate().find(|(_, row)| row.id == id))
        else {
            return (self.focus_anchor.clone().upcast(), false);
        };
        let button = self.row_buttons.iter().find(|(position, kind, button)| {
            *position == index && *kind == RowAction::Rename && button.is_sensitive()
        });
        (
            button.map_or_else(
                || self.focus_anchor.clone().upcast(),
                |(_, _, button)| button.clone().upcast(),
            ),
            row.renaming,
        )
    }

    fn focus_rename_target(&mut self, id: String, button: gtk::Widget, pending: bool) {
        self.return_to_rename = pending.then_some(id);
        button.grab_focus();
    }

    fn status_page(
        &mut self,
        empty: bool,
        connected: bool,
        can_create: bool,
        updating: bool,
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
        } else if updating {
            let spinner = adw::Spinner::builder()
                .accessible_role(gtk::AccessibleRole::Presentation)
                .halign(gtk::Align::Center)
                .width_request(32)
                .height_request(32)
                .build();
            status.set_child(Some(&spinner));
            status.set_title(&gettext("Updating lists…"));
            status.set_description(Some(&gettext(
                "ZapTide checks this device first and requests lists from WhatsApp if needed.",
            )));
            status
                .upcast_ref::<gtk::Widget>()
                .update_state(&[gtk::accessible::State::Busy(true)]);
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
            } else if row.renaming {
                Some(gettext("Renaming…"))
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
            if !row.renaming {
                let dot = gtk::Image::from_icon_name("media-record-symbolic");
                dot.set_pixel_size(12);
                dot.set_valign(gtk::Align::Center);
                dot.add_css_class("zaptide-list-dot");
                dot.add_css_class(crate::model::list_color::list_color_class(row.slot));
                dot.set_accessible_role(gtk::AccessibleRole::Presentation);
                entry.add_prefix(&dot);
            }
            if row.deleting || row.renaming || row.membership_pending {
                entry
                    .upcast_ref::<gtk::Widget>()
                    .update_state(&[gtk::accessible::State::Busy(true)]);
                let spinner = adw::Spinner::new();
                spinner
                    .upcast_ref::<gtk::Widget>()
                    .set_accessible_role(gtk::AccessibleRole::Presentation);
                spinner.set_valign(gtk::Align::Center);
                if row.renaming {
                    entry.add_prefix(&spinner);
                } else {
                    entry.add_suffix(&spinner);
                }
            }
            let rename =
                self.row_button(row, RowAction::Rename, connected && row.can_rename, sender);
            entry.add_suffix(&rename);
            self.row_buttons.push((index, RowAction::Rename, rename));
            if !row.deleting && (!row.membership_pending || row.renaming) {
                let delete =
                    self.row_button(row, RowAction::Delete, connected && !row.renaming, sender);
                delete.update_relation(&[gtk::accessible::Relation::DescribedBy(&[
                    message.upcast_ref()
                ])]);
                entry.add_suffix(&delete);
                self.row_buttons.push((index, RowAction::Delete, delete));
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

    fn row_button(
        &self,
        row: &ListRow,
        kind: RowAction,
        enabled: bool,
        sender: &ComponentSender<NativeApplication>,
    ) -> gtk::Button {
        let (icon, template) = match kind {
            RowAction::Rename => ("document-edit-symbolic", gettext("Rename “{list}”")),
            RowAction::Delete => ("user-trash-symbolic", gettext("Delete “{list}”")),
        };
        let button = gtk::Button::from_icon_name(icon);
        button.set_valign(gtk::Align::Center);
        button.set_sensitive(enabled);
        button.add_css_class("flat");
        let label = template.replace("{list}", &row.name);
        button.set_tooltip_text(Some(&label));
        button.update_property(&[gtk::accessible::Property::Label(&label)]);
        let dialog = self.dialog.downgrade();
        let sender = sender.clone();
        let id = row.id.clone();
        button.connect_clicked(move |_| {
            let action = match kind {
                RowAction::Rename => ListManagerAction::Rename(id.clone()),
                RowAction::Delete => ListManagerAction::ConfirmDelete(id.clone()),
            };
            send_action(&sender, &dialog, action);
        });
        button
    }

    fn set_refresh_status(&mut self, result: Option<ListRefreshOutcome>) {
        self.refreshing = result.is_none();
        let message = match result {
            None => gettext("Checking lists on this device…"),
            Some(ListRefreshOutcome::Synced) => gettext("Checked lists on this device"),
            Some(ListRefreshOutcome::Unavailable) => {
                gettext("The lists are still unavailable on this device")
            }
            Some(ListRefreshOutcome::Failed) => gettext("Could not check lists on this device"),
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
        origin: gtk::Widget,
        sender: &ComponentSender<Self>,
    ) {
        if account != self.active_account || self.list_manager.is_some() {
            return;
        }
        if let Some(button) = origin.downcast_ref::<gtk::MenuButton>() {
            button.popdown();
        }
        origin.grab_focus();
        let mut manager = ListManager::new(account, origin, sender);
        manager.sync(
            self.custom_lists.as_deref(),
            self.link.is_connected(),
            self.lists_updating,
            self.list_creating.as_deref(),
            false,
            sender,
        );
        manager.results.set_visible(
            self.list_batch_completed
                .latest_with_attention(&self.active_account)
                .is_some(),
        );
        manager.dialog.present(Some(&self.window));
        self.list_manager = Some(manager);
    }

    pub(super) fn sync_list_manager(&mut self, sender: &ComponentSender<Self>) {
        if let Some(manager) = self.list_manager.as_mut() {
            manager.results.set_visible(
                self.list_batch_completed
                    .latest_with_attention(&self.active_account)
                    .is_some(),
            );
            manager.sync(
                self.custom_lists.as_deref(),
                self.link.is_connected(),
                self.lists_updating,
                self.list_creating.as_deref(),
                self.window.visible_dialog().as_ref() == Some(&manager.dialog),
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
            let visible = self.window.visible_dialog();
            if visible.is_none()
                || visible.as_ref().is_some_and(|dialog| {
                    origin.ancestor(adw::Dialog::static_type()).as_ref()
                        == Some(dialog.upcast_ref())
                })
            {
                origin.grab_focus();
            }
            return;
        }
        if matches!(action, ListManagerAction::FocusAnchorLost) {
            manager.return_to_rename = None;
            return;
        }
        if let ListManagerAction::RefreshFinished(synced) = action {
            if manager.refreshing {
                manager.set_refresh_status(Some(synced));
            }
            return;
        }
        if matches!(action, ListManagerAction::ViewLastResults) {
            if self.window.visible_dialog().as_ref() != Some(&dialog) {
                return;
            }
            if let Some(id) = self
                .list_batch_completed
                .latest_with_attention(&self.active_account)
            {
                self.show_retained_list_results(id, 0, dialog.upcast_ref(), sender);
            }
            return;
        }
        if !self.link.is_connected() {
            return;
        }
        match action {
            ListManagerAction::Rename(id) => {
                if self.window.visible_dialog().as_ref() == Some(&dialog) {
                    self.open_rename_list_dialog(&id, sender);
                }
            }
            ListManagerAction::Refresh => {
                if manager.refreshing || manager.retry.is_none() {
                    return;
                }
                let (reply, mut result) = tokio::sync::mpsc::channel(1);
                if let Some(backend) = &self.backend {
                    manager.set_refresh_status(None);
                    backend.send(Command::RefreshCustomLists { reply });
                    let sender = sender.clone();
                    let dialog = dialog.downgrade();
                    relm4::spawn_local(async move {
                        let outcome = tokio::select! {
                            result = result.recv() => result.unwrap_or(ListRefreshOutcome::Failed),
                            () = gtk::glib::timeout_future_seconds(5) => ListRefreshOutcome::Failed,
                        };
                        send_action(
                            &sender,
                            &dialog,
                            ListManagerAction::RefreshFinished(outcome),
                        );
                    });
                } else {
                    manager.set_refresh_status(Some(ListRefreshOutcome::Failed));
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
            ListManagerAction::Close
            | ListManagerAction::FocusAnchorLost
            | ListManagerAction::ViewLastResults
            | ListManagerAction::RefreshFinished(_) => unreachable!(),
        }
    }

    pub(super) fn handle_list_results_action(
        &mut self,
        account: AccountId,
        parent: &gtk::Widget,
        action: ListResultsAction,
        sender: &ComponentSender<Self>,
    ) {
        if account != self.active_account {
            return;
        }
        let visible = self.window.visible_dialog();
        if parent == self.window.upcast_ref::<gtk::Widget>() {
            if visible.is_some() {
                return;
            }
        } else if visible
            .as_ref()
            .map(|dialog| dialog.upcast_ref::<gtk::Widget>())
            != Some(parent)
        {
            return;
        }
        match action {
            ListResultsAction::View(id, offset) => {
                self.show_retained_list_results(id, offset, parent, sender)
            }
            ListResultsAction::Discard(id) => {
                self.discard_list_batch_results(id);
                self.sync_list_manager(sender);
            }
        }
    }

    fn show_retained_list_results(
        &self,
        id: u64,
        offset: usize,
        parent: &gtk::Widget,
        sender: &ComponentSender<Self>,
    ) {
        const PAGE_SIZE: usize = super::list_batch_flow::LIST_RESULTS_PAGE_SIZE;
        let Some(rows) = self.list_batch_completed.presented_rows(
            &self.active_account,
            id,
            offset,
            PAGE_SIZE + 1,
        ) else {
            return;
        };
        let rows: Vec<_> = rows.collect();
        let has_next = rows.len() > PAGE_SIZE;
        let details = super::list_batch_flow::BatchFlow::format_presented_details(
            rows.into_iter().take(PAGE_SIZE),
        );
        let label = gtk::Label::builder()
            .label(&details)
            .wrap(true)
            .xalign(0.0)
            .selectable(true)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .child(&label)
            .max_content_height(300)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let alert = adw::AlertDialog::builder()
            .heading(gettext("List Changes"))
            .extra_child(&scroll)
            .build();
        alert.add_response("close", &gettext("Close"));
        alert.add_response("discard", &gettext("Discard Results"));
        if offset > 0 {
            alert.add_response("previous", &gettext("Previous Page"));
        }
        if has_next {
            alert.add_response("next", &gettext("Next Page"));
        }
        alert.set_close_response("close");
        alert.set_default_response(Some("close"));
        let parent = parent.downgrade();
        let response_parent = parent.clone();
        let account = self.active_account;
        let sender = sender.clone();
        alert.connect_response(None, move |_, response| {
            let action = match response {
                "discard" => ListResultsAction::Discard(id),
                "previous" => ListResultsAction::View(id, offset.saturating_sub(PAGE_SIZE)),
                "next" => ListResultsAction::View(id, offset.saturating_add(PAGE_SIZE)),
                _ => return,
            };
            sender.input(Input::ListResultsAction(
                account,
                response_parent.clone().into(),
                action,
            ));
        });
        if let Some(parent) = parent.upgrade() {
            alert.present(Some(&parent));
        }
    }

    fn deletable_list(&self, id: &str) -> Option<&CustomChatList> {
        self.custom_lists
            .as_ref()?
            .iter()
            .find(|list| list.id == id && delete_enabled(list))
    }

    pub(super) fn focus_list_rename(&mut self, id: &str) {
        if let Some(manager) = self.list_manager.as_mut().filter(|manager| {
            manager.account == self.active_account
                && self.window.visible_dialog().as_ref() == Some(&manager.dialog)
        }) {
            let rows = manager
                .rendered
                .as_ref()
                .and_then(|previous| previous.rows.as_deref());
            let (target, pending) = manager.rename_focus_target(rows, id);
            manager.focus_rename_target(id.to_owned(), target, pending && self.link.is_connected());
        }
    }

    /// In the Lists dialog when it is open, where a toast stays with the list
    /// it is about; in the window otherwise.
    pub(super) fn show_list_batch_details(
        &self,
        id: u64,
        message: &str,
        details: &str,
        keep_editor: bool,
        sender: &ComponentSender<Self>,
    ) {
        let label = gtk::Label::builder()
            .label(details)
            .wrap(true)
            .xalign(0.0)
            .selectable(true)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .child(&label)
            .max_content_height(300)
            .propagate_natural_height(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let alert = adw::AlertDialog::builder()
            .heading(gettext("List Changes"))
            .body(message)
            .extra_child(&scroll)
            .build();
        alert.add_response("close", &gettext("Close"));
        alert.add_response("view", &gettext("View Results"));
        alert.set_close_response("close");
        let parent: gtk::Widget =
            if let Some(dialog) = self.window.visible_dialog().filter(|_| keep_editor) {
                dialog.upcast()
            } else if let Some(manager) = self.list_manager.as_ref() {
                manager.dialog.clone().upcast()
            } else {
                self.window.clone().upcast()
            };
        let weak = parent.downgrade();
        let account = self.active_account;
        let sender = sender.clone();
        alert.connect_response(None, move |_, response| {
            if response == "view" {
                sender.input(Input::ListResultsAction(
                    account,
                    weak.clone().into(),
                    ListResultsAction::View(id, 0),
                ));
            }
        });
        alert.present(Some(&parent));
    }

    pub(super) fn show_list_name_message(&mut self, message: String) {
        let toast = super::list_name_dialog::list_name_toast(&message);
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
