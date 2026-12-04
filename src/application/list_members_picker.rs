use crate::{
    i18n::{gettext, ngettext},
    model::{Chat, list_members::ListMembers},
};
use adw::prelude::*;
use relm4::{adw, gtk};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
};

type Checks = Vec<(String, String, gtk::ListBoxRow, gtk::CheckButton)>;

pub(super) struct MembersPicker {
    dialog: gtk::glib::WeakRef<adw::Dialog>,
    checks: Rc<Checks>,
    touched: Rc<RefCell<HashSet<String>>>,
    updating: Rc<Cell<bool>>,
    count: Rc<Cell<usize>>,
    subtitle: gtk::Label,
}

impl MembersPicker {
    pub(super) fn sync(&self, selected: &ListMembers) {
        if !self
            .dialog
            .upgrade()
            .is_some_and(|dialog| dialog.is_visible())
        {
            return;
        }
        let touched = self.touched.borrow();
        let mut count = selected.count();
        self.updating.set(true);
        for (id, _, _, check) in self.checks.iter() {
            if touched.contains(id) {
                match (selected.contains(id), check.is_active()) {
                    (false, true) => count += 1,
                    (true, false) => count = count.saturating_sub(1),
                    _ => {}
                }
            } else {
                check.set_active(selected.contains(id));
            }
        }
        self.updating.set(false);
        self.count.set(count);
        set_count(&self.subtitle, count);
    }
}

fn set_count(label: &gtk::Label, count: usize) {
    label.set_label(
        &ngettext("{count} chat selected", "{count} chats selected", count)
            .replace("{count}", &count.to_string()),
    );
}

pub(super) fn present(
    parent: &impl IsA<gtk::Widget>,
    chats: &[Rc<Chat>],
    selected: &ListMembers,
    snapshot: &[String],
    list_name: Option<&str>,
    color_slot: Option<u8>,
    apply: impl Fn(Vec<(String, bool)>) + 'static,
) -> MembersPicker {
    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettext("Search chats and groups"))
        .build();
    search.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Search chats and groups",
    ))]);
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_valign(gtk::Align::Start);
    list.add_css_class("boxed-list");
    let mut checks = Vec::new();
    let touched = Rc::new(RefCell::new(HashSet::new()));
    let updating = Rc::new(Cell::new(false));
    let count = Rc::new(Cell::new(selected.count()));
    let subtitle = gtk::Label::new(None);
    subtitle.add_css_class("zaptide-list-selection-count");
    subtitle.add_css_class("caption");
    subtitle.add_css_class("dim-label");
    set_count(&subtitle, count.get());
    for id in snapshot {
        let Some(chat) = chats
            .iter()
            .find(|chat| chat.id == *id && !chat.locked && super::lists::can_join_list(&chat.id))
        else {
            continue;
        };
        let check = gtk::CheckButton::with_label(&chat.name);
        let mut child = check.first_child();
        while let Some(widget) = child {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                label.set_wrap(true);
                label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                label.set_max_width_chars(32);
            }
            child = widget.next_sibling();
        }
        check.set_active(selected.contains(&chat.id));
        check.set_hexpand(true);
        check.set_direction(match gtk::Widget::default_direction() {
            gtk::TextDirection::Rtl => gtk::TextDirection::Ltr,
            _ => gtk::TextDirection::Rtl,
        });
        let current_count = count.clone();
        let current_subtitle = subtitle.clone();
        let changed = touched.clone();
        let syncing = updating.clone();
        let chat_id = chat.id.clone();
        check.connect_toggled(move |check| {
            if syncing.get() {
                return;
            }
            changed.borrow_mut().insert(chat_id.clone());
            let next = if check.is_active() {
                current_count.get() + 1
            } else {
                current_count.get().saturating_sub(1)
            };
            current_count.set(next);
            set_count(&current_subtitle, next);
        });
        let avatar = adw::Avatar::new(36, Some(&chat.name), true);
        avatar
            .upcast_ref::<gtk::Widget>()
            .set_accessible_role(gtk::AccessibleRole::Presentation);
        let contents = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        contents.set_margin_top(12);
        contents.set_margin_bottom(12);
        contents.set_margin_start(12);
        contents.set_margin_end(12);
        contents.append(&avatar);
        contents.append(&check);
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&contents));
        row.set_activatable(false);
        list.append(&row);
        checks.push((chat.id.clone(), chat.name.to_lowercase(), row, check));
    }
    let checks = Rc::new(checks);
    let empty = adw::StatusPage::builder()
        .icon_name("chat-message-new-symbolic")
        .title(gettext("No Chats Available"))
        .build();
    let no_results = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title(gettext("No Results Found"))
        .description(gettext("Try a different search"))
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&list)
        .build();
    let stack = gtk::Stack::new();
    stack.set_vexpand(true);
    stack.add_named(&scroll, Some("chats"));
    stack.add_named(&empty, Some("empty"));
    stack.add_named(&no_results, Some("no-results"));
    stack.set_visible_child_name(if checks.is_empty() { "empty" } else { "chats" });
    let filtered = checks.clone();
    let search_stack = stack.clone();
    search.connect_search_changed(move |entry| {
        let query = entry.text().to_lowercase();
        let mut matches = false;
        for (_, name, row, _) in filtered.iter() {
            let visible = name.contains(&query);
            row.set_visible(visible);
            matches |= visible;
        }
        search_stack.set_visible_child_name(if filtered.is_empty() {
            "empty"
        } else if matches {
            "chats"
        } else {
            "no-results"
        });
    });
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.append(&search);
    content.append(&stack);
    let cancel = gtk::Button::with_label(&gettext("Cancel"));
    let done = gtk::Button::with_label(&gettext("Done"));
    done.add_css_class("suggested-action");
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(false);
    header.pack_start(&cancel);
    header.pack_end(&done);
    let heading = gtk::Label::new(Some(&gettext("Add chats")));
    heading.add_css_class("heading");
    let context = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    context.set_halign(gtk::Align::Center);
    if let Some(name) = list_name.filter(|name| !name.trim().is_empty()) {
        let dot = gtk::Image::from_icon_name("media-record-symbolic");
        dot.set_pixel_size(10);
        dot.add_css_class("zaptide-list-dot");
        dot.add_css_class(crate::model::list_color::list_color_class(color_slot));
        dot.set_accessible_role(gtk::AccessibleRole::Presentation);
        let name = gtk::Label::new(Some(name));
        name.add_css_class("caption");
        name.add_css_class("dim-label");
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_max_width_chars(20);
        context.append(&dot);
        context.append(&name);
        let separator = gtk::Label::new(Some("·"));
        separator.add_css_class("dim-label");
        separator.set_accessible_role(gtk::AccessibleRole::Presentation);
        context.append(&separator);
    }
    context.append(&subtitle);
    let title = gtk::Box::new(gtk::Orientation::Vertical, 0);
    title.append(&heading);
    title.append(&context);
    header.set_title_widget(Some(&title));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    let dialog = adw::Dialog::builder()
        .title(gettext("Add chats and groups"))
        .content_width(340)
        .content_height(520)
        .child(&toolbar)
        .focus_widget(&search)
        .build();
    let picker = MembersPicker {
        dialog: dialog.downgrade(),
        checks: checks.clone(),
        touched: touched.clone(),
        updating,
        count,
        subtitle,
    };
    let weak = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
    });
    let weak = dialog.downgrade();
    done.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            apply(
                checks
                    .iter()
                    .filter(|(id, _, _, _)| touched.borrow().contains(id))
                    .map(|(id, _, _, check)| (id.clone(), check.is_active()))
                    .collect(),
            );
            dialog.close();
        }
    });
    dialog.present(Some(parent));
    picker
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        time::{Duration, Instant},
    };

    fn find(
        widget: &gtk::Widget,
        predicate: &impl Fn(&gtk::Widget) -> bool,
    ) -> Option<gtk::Widget> {
        if predicate(widget) {
            return Some(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find(&current, predicate) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }

    fn wait(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline);
            gtk::glib::MainContext::default().iteration(false);
        }
    }

    #[test]
    #[ignore = "requires a private Xvfb display and xdotool"]
    fn picker_search_keyboard_apply_and_cancel_preserve_hidden_members() {
        adw::init().unwrap();
        let styles = gtk::CssProvider::new();
        styles.load_from_string(include_str!("../../data/style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &styles,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let window = adw::Window::builder()
            .title("Synthetic list selection")
            .default_width(360)
            .default_height(600)
            .build();
        window.present();
        wait(|| window.is_mapped());
        let chats = vec![
            Rc::new(Chat::new("1@s.whatsapp.net".into(), "Ana".into())),
            Rc::new(Chat::new("2@g.us".into(), "Team".into())),
            Rc::new(Chat::new("3@s.whatsapp.net".into(), "+1 555 0100".into())),
            Rc::new(Chat::new("4@s.whatsapp.net".into(), "Ana".into())),
            Rc::new(Chat::new(
                "5@g.us".into(),
                "A synthetic group with a very long name that must remain readable on narrow screens"
                    .into(),
            )),
        ];
        let selected = ListMembers::new(["1@s.whatsapp.net", "hidden@s.whatsapp.net"]);
        let applied = Rc::new(RefCell::new(Vec::new()));
        let result = applied.clone();
        let picker = present(
            &window,
            &chats,
            &selected,
            &[
                "1@s.whatsapp.net".into(),
                "2@g.us".into(),
                "3@s.whatsapp.net".into(),
                "4@s.whatsapp.net".into(),
                "5@g.us".into(),
            ],
            Some("Weekend"),
            Some(0),
            move |values| *result.borrow_mut() = values,
        );
        wait(|| window.visible_dialog().is_some());
        let dialog = window.visible_dialog().unwrap();
        assert!(
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text() == "Weekend")
            })
            .is_some()
        );
        let dot = find(dialog.upcast_ref(), &|widget| {
            widget.has_css_class("zaptide-list-color-0")
        })
        .unwrap();
        assert_eq!(dot.accessible_role(), gtk::AccessibleRole::Presentation);
        let separator = find(dialog.upcast_ref(), &|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == "·")
        })
        .unwrap();
        assert_eq!(
            separator.accessible_role(),
            gtk::AccessibleRole::Presentation
        );
        let check = |name: &str| {
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::CheckButton>()
                    .is_some_and(|check| check.label().as_deref() == Some(name))
            })
            .unwrap()
            .downcast::<gtk::CheckButton>()
            .unwrap()
        };
        let ana = check("Ana");
        let team = check("Team");
        let phone = check("+1 555 0100");
        assert_eq!(dialog.content_width(), 340);
        let long_name = check(
            "A synthetic group with a very long name that must remain readable on narrow screens",
        );
        let long_label = find(long_name.upcast_ref(), &|widget| widget.is::<gtk::Label>())
            .unwrap()
            .downcast::<gtk::Label>()
            .unwrap();
        assert!(long_label.wraps());
        wait(|| long_label.is_mapped() && long_label.width() > 0);
        let bounds = long_label.compute_bounds(&window).unwrap();
        assert!(bounds.x() >= 0.0);
        assert!(bounds.x() + bounds.width() <= window.width() as f32);
        assert!(!phone.is_active());
        let duplicate = &picker.checks[3].3;
        assert_eq!(duplicate.label().as_deref(), Some("Ana"));
        assert!(!duplicate.is_active());
        duplicate.set_active(true);
        assert!(ana.is_active());
        duplicate.set_active(false);
        assert!(ana.is_active());
        assert!(!team.is_active());
        let count = || {
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.has_css_class("zaptide-list-selection-count"))
            })
            .unwrap()
            .downcast::<gtk::Label>()
            .unwrap()
            .text()
        };
        assert_eq!(count(), "2 chats selected");
        let avatar = find(dialog.upcast_ref(), &|widget| widget.is::<adw::Avatar>()).unwrap();
        assert_eq!(avatar.accessible_role(), gtk::AccessibleRole::Presentation);
        if let Some(path) = std::env::var_os("ZAPTIDE_TEST_PICKER_CAPTURE") {
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                gtk::glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                std::process::Command::new("import")
                    .arg("-window")
                    .arg("Synthetic list selection")
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let search = find(dialog.upcast_ref(), &|w| w.is::<gtk::SearchEntry>())
            .unwrap()
            .downcast::<gtk::SearchEntry>()
            .unwrap();
        search.set_text("Chat 1");
        wait(|| {
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<adw::StatusPage>()
                    .is_some_and(|page| page.is_mapped() && page.title() == "No Results Found")
            })
            .is_some()
        });
        search.set_text("not found");
        wait(|| {
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<adw::StatusPage>()
                    .is_some_and(|page| page.is_mapped() && page.title() == "No Results Found")
            })
            .is_some()
        });
        search.set_text("team");
        wait(|| !ana.parent().unwrap().parent().unwrap().is_visible());
        assert!(team.parent().unwrap().parent().unwrap().is_visible());
        search.set_text("555");
        wait(|| {
            phone.parent().unwrap().parent().unwrap().is_visible()
                && !team.parent().unwrap().parent().unwrap().is_visible()
        });
        search.set_text("");
        wait(|| ana.parent().unwrap().parent().unwrap().is_visible());
        assert!(
            std::process::Command::new("xdotool")
                .args([
                    "search",
                    "--name",
                    "Synthetic list selection",
                    "windowfocus"
                ])
                .status()
                .unwrap()
                .success()
        );
        wait(|| window.is_active());
        team.grab_focus();
        wait(|| team.has_focus());
        assert!(
            std::process::Command::new("xdotool")
                .args(["key", "space"])
                .status()
                .unwrap()
                .success()
        );
        wait(|| team.is_active());
        assert_eq!(count(), "3 chats selected");
        ana.grab_focus();
        wait(|| ana.has_focus());
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            gtk::glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(10));
        }
        let ana_label = find(ana.upcast_ref(), &|widget| widget.is::<gtk::Label>()).unwrap();
        let bounds = ana_label.compute_bounds(&window).unwrap();
        assert!(
            std::process::Command::new("xdotool")
                .args([
                    "search",
                    "--name",
                    "Synthetic list selection",
                    "mousemove",
                    "--window",
                    "%1",
                    &(bounds.x() + bounds.width() / 2.0).to_string(),
                    &(bounds.y() + bounds.height() / 2.0).to_string(),
                    "click",
                    "1",
                ])
                .status()
                .unwrap()
                .success()
        );
        wait(|| !ana.is_active());
        assert_eq!(count(), "2 chats selected");
        let button = |text: &str| {
            find(dialog.upcast_ref(), &|w| {
                w.downcast_ref::<gtk::Button>()
                    .is_some_and(|b| b.label().as_deref() == Some(text))
            })
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap()
        };
        button("Done").emit_clicked();
        wait(|| !applied.borrow().is_empty());
        let mut updated = selected;
        for (id, value) in applied.borrow().iter() {
            updated.set(id, *value);
        }
        assert!(updated.contains("hidden@s.whatsapp.net"));
        assert_eq!(updated.count(), 2);
        assert!(!updated.contains("1@s.whatsapp.net"));
        assert!(updated.contains("2@g.us"));
        wait(|| window.visible_dialog().is_none());
        let cancelled = Rc::new(RefCell::new(false));
        let called = cancelled.clone();
        present(
            &window,
            &chats,
            &updated,
            &["1@s.whatsapp.net".into(), "2@g.us".into()],
            Some("Weekend"),
            Some(0),
            move |_| *called.borrow_mut() = true,
        );
        wait(|| window.visible_dialog().is_some());
        let dialog = window.visible_dialog().unwrap();
        let selected_again = find(dialog.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::CheckButton>()
                .is_some_and(|check| check.label().as_deref() == Some("Team"))
        })
        .unwrap()
        .downcast::<gtk::CheckButton>()
        .unwrap();
        assert!(selected_again.is_active());
        selected_again.set_active(false);
        let cancel = find(dialog.upcast_ref(), &|w| {
            w.downcast_ref::<gtk::Button>()
                .is_some_and(|b| b.label().as_deref() == Some("Cancel"))
        })
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
        cancel.emit_clicked();
        wait(|| window.visible_dialog().is_none());
        assert!(!*cancelled.borrow());
        present(&window, &[], &updated, &[], None, None, |_| {});
        wait(|| window.visible_dialog().is_some());
        let dialog = window.visible_dialog().unwrap();
        wait(|| {
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<adw::StatusPage>()
                    .is_some_and(|page| page.is_mapped() && page.title() == "No Chats Available")
            })
            .is_some()
        });
        dialog.close();
        wait(|| window.visible_dialog().is_none());
        let many: Vec<_> = (0..500)
            .map(|i| {
                Rc::new(Chat::new(
                    format!("{i}@s.whatsapp.net"),
                    format!("Chat {i:03}"),
                ))
            })
            .collect();
        let started = Instant::now();
        let ids: Vec<_> = many.iter().map(|chat| chat.id.clone()).collect();
        present(&window, &many, &updated, &ids, None, None, |_| {});
        wait(|| window.visible_dialog().is_some());
        let created = started.elapsed();
        let dialog = window.visible_dialog().unwrap();
        let search = find(dialog.upcast_ref(), &|w| w.is::<gtk::SearchEntry>())
            .unwrap()
            .downcast::<gtk::SearchEntry>()
            .unwrap();
        let started = Instant::now();
        search.set_text("not found");
        wait(|| {
            find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<adw::StatusPage>()
                    .is_some_and(|page| page.is_mapped() && page.title() == "No Results Found")
            })
            .is_some()
        });
        eprintln!(
            "500 synthetic chats: present={created:?}, search={:?}",
            started.elapsed()
        );
        dialog.close();
        window.destroy();
    }
}
