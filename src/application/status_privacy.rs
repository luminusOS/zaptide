//! Who a status update is shared with: the choices and the contact picker.
//! The worker remembers the choice in the encrypted archive.

use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::{cell::RefCell, collections::HashSet, rc::Rc};

use crate::i18n::gettext;
use crate::model::status::{StatusPrivacy, StatusPrivacyMode as Mode};

/// One line for the button that opens the dialog.
pub(super) fn summary(choice: &StatusPrivacy) -> String {
    let count = |list: &[String]| list.len().to_string();
    match choice.mode {
        Mode::Public => gettext("Public"),
        Mode::Contacts => gettext("My contacts"),
        Mode::Except => {
            gettext("My contacts except {count}").replace("{count}", &count(&choice.except))
        }
        Mode::Only => gettext("Only {count} selected").replace("{count}", &count(&choice.only)),
    }
}

/// Opens the privacy dialog over `parent`; `on_done` runs once when it
/// closes, with the choice made.
pub(super) fn show_status_privacy(
    parent: &adw::Dialog,
    contacts: Rc<Vec<(String, String)>>,
    choice: StatusPrivacy,
    on_done: impl Fn(StatusPrivacy) + 'static,
) {
    let dialog = adw::Dialog::builder()
        .title(gettext("Status privacy"))
        .content_width(420)
        .content_height(560)
        .build();
    let navigation = adw::NavigationView::new();
    let state = Rc::new(RefCell::new(choice));

    let group = adw::PreferencesGroup::new();
    group.set_description(Some(&gettext("Choose who can see your status updates")));
    let first = gtk::CheckButton::new();

    // One radio row per mode; the list modes also open their picker.
    let rows: Rc<RefCell<Vec<(Mode, adw::ActionRow)>>> = Rc::default();
    let refresh: Rc<dyn Fn()> = {
        let (state, rows) = (Rc::clone(&state), Rc::clone(&rows));
        Rc::new(move || {
            let choice = state.borrow();
            for (mode, row) in rows.borrow().iter() {
                let text = match mode {
                    Mode::Public => gettext("Everyone whose number ZapTide knows, saved or not"),
                    Mode::Contacts => gettext("Share with the contacts you have saved"),
                    Mode::Except => count_text(
                        &choice.except,
                        gettext("Nobody excluded"),
                        gettext("{count} excluded"),
                    ),
                    Mode::Only => count_text(
                        &choice.only,
                        gettext("Nobody selected"),
                        gettext("{count} selected"),
                    ),
                };
                row.set_subtitle(&text);
            }
        })
    };

    let open_picker: Rc<dyn Fn(Mode)> = {
        let (navigation, contacts, state, refresh) = (
            navigation.downgrade(),
            Rc::clone(&contacts),
            Rc::clone(&state),
            Rc::clone(&refresh),
        );
        Rc::new(move |mode| {
            let Some(navigation) = navigation.upgrade() else {
                return;
            };
            let (title, selected) = {
                let choice = state.borrow();
                match mode {
                    Mode::Except => (gettext("Hide from"), choice.except.clone()),
                    Mode::Only => (gettext("Share with"), choice.only.clone()),
                    Mode::Public | Mode::Contacts => return,
                }
            };
            let (state, refresh) = (Rc::clone(&state), Rc::clone(&refresh));
            let page = picker_page(&title, &contacts, selected, move |chosen| {
                let mut choice = state.borrow_mut();
                match mode {
                    Mode::Except => choice.except = chosen,
                    Mode::Only => choice.only = chosen,
                    Mode::Public | Mode::Contacts => {}
                }
                drop(choice);
                refresh();
            });
            navigation.push(&page);
        })
    };

    let entries = [
        (Mode::Public, gettext("Public")),
        (Mode::Contacts, gettext("My contacts")),
        (Mode::Except, gettext("My contacts except…")),
        (Mode::Only, gettext("Only share with…")),
    ];
    for (mode, title) in entries {
        let radio = if mode == Mode::Public {
            first.clone()
        } else {
            let radio = gtk::CheckButton::new();
            radio.set_group(Some(&first));
            radio
        };
        radio.set_active(state.borrow().mode == mode);
        radio.set_valign(gtk::Align::Center);
        let row = adw::ActionRow::builder()
            .title(title.as_str())
            .activatable_widget(&radio)
            .build();
        row.add_prefix(&radio);
        if matches!(mode, Mode::Except | Mode::Only) {
            let edit = gtk::Button::builder()
                .icon_name("go-next-symbolic")
                .tooltip_text(gettext("Choose contacts"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            edit.update_property(&[gtk::accessible::Property::Label(&gettext(
                "Choose contacts",
            ))]);
            let open_picker = Rc::clone(&open_picker);
            edit.connect_clicked(move |_| open_picker(mode));
            row.add_suffix(&edit);
        }
        let (state, open_picker) = (Rc::clone(&state), Rc::clone(&open_picker));
        radio.connect_toggled(move |radio| {
            if !radio.is_active() {
                return;
            }
            let empty = {
                let mut choice = state.borrow_mut();
                choice.mode = mode;
                match mode {
                    Mode::Public | Mode::Contacts | Mode::Except => false,
                    Mode::Only => choice.only.is_empty(),
                }
            };
            // Sharing with a list that is empty reaches nobody: ask for it.
            if empty {
                open_picker(mode);
            }
        });
        group.add(&row);
        rows.borrow_mut().push((mode, row));
    }
    refresh();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.append(&group);

    let done = gtk::Button::builder()
        .label(gettext("Done"))
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::new();
    header.pack_end(&done);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    let root = adw::NavigationPage::new(&toolbar, &gettext("Status privacy"));
    navigation.add(&root);
    dialog.set_child(Some(&navigation));

    {
        let dialog = dialog.downgrade();
        done.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }
    dialog.connect_closed(move |_| on_done(state.borrow().clone()));
    dialog.present(Some(parent));
}

fn count_text(list: &[String], none: String, some: String) -> String {
    if list.is_empty() {
        none
    } else {
        some.replace("{count}", &list.len().to_string())
    }
}

/// A searchable list of contacts with a check beside each; `changed` runs
/// with the ids checked every time one is toggled.
fn picker_page(
    title: &str,
    contacts: &[(String, String)],
    selected: Vec<String>,
    changed: impl Fn(Vec<String>) + 'static,
) -> adw::NavigationPage {
    let chosen: Rc<RefCell<HashSet<String>>> =
        Rc::new(RefCell::new(selected.into_iter().collect()));
    let changed = Rc::new(changed);
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    for (id, name) in contacts {
        let check = gtk::CheckButton::new();
        check.set_valign(gtk::Align::Center);
        check.set_active(chosen.borrow().contains(id));
        let phone = id.split('@').next().unwrap_or_default();
        let row = adw::ActionRow::builder()
            .title(glib_escape(name))
            .subtitle(glib_escape(phone))
            .activatable_widget(&check)
            .build();
        row.add_prefix(&check);
        let (id, chosen, changed) = (id.clone(), Rc::clone(&chosen), Rc::clone(&changed));
        check.connect_toggled(move |check| {
            let ids = {
                let mut chosen = chosen.borrow_mut();
                if check.is_active() {
                    chosen.insert(id.clone());
                } else {
                    chosen.remove(&id);
                }
                let mut ids: Vec<String> = chosen.iter().cloned().collect();
                ids.sort();
                ids
            };
            changed(ids);
        });
        // The row's name carries what the search matches against.
        row.set_widget_name(&format!("{name} {phone}").to_lowercase());
        list.append(&row);
    }

    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettext("Search contacts"))
        .hexpand(true)
        .build();
    let query = Rc::new(RefCell::new(String::new()));
    {
        let (list, query) = (list.downgrade(), Rc::clone(&query));
        search.connect_search_changed(move |search| {
            *query.borrow_mut() = search.text().trim().to_lowercase();
            if let Some(list) = list.upgrade() {
                list.invalidate_filter();
            }
        });
    }
    {
        let query = Rc::clone(&query);
        list.set_filter_func(move |row| {
            let query = query.borrow();
            query.is_empty() || row.widget_name().contains(query.as_str())
        });
    }

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    list.set_margin_start(12);
    list.set_margin_end(12);
    list.set_margin_top(6);
    list.set_margin_bottom(12);
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk::Label::new(Some(title))));
    toolbar.add_top_bar(&header);
    let search_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    search_bar.set_margin_start(12);
    search_bar.set_margin_end(12);
    search_bar.set_margin_top(6);
    search_bar.append(&search);
    toolbar.add_top_bar(&search_bar);
    toolbar.set_content(Some(&scroller));
    adw::NavigationPage::new(&toolbar, title)
}

/// Titles are plain text, but ActionRow reads markup.
fn glib_escape(text: &str) -> String {
    gtk::glib::markup_escape_text(text).to_string()
}
