//! Our own picture at the top of the chat list: it opens the linked
//! accounts, each with its unread chats, and a way to add another. A dot on
//! it says another account has unread chats.

use crate::account::AccountId;
use crate::i18n::gettext;
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum RowState {
    #[default]
    Ready,
    SignedOut,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SwitcherRow {
    pub(super) id: AccountId,
    pub(super) label: String,
    pub(super) phone: Option<String>,
    pub(super) avatar: Option<std::path::PathBuf>,
    pub(super) unread: usize,
    pub(super) state: RowState,
}

impl SwitcherRow {
    pub(super) fn subtitle(&self) -> String {
        match self.state {
            RowState::SignedOut => gettext("Signed out"),
            RowState::Failed => gettext("Couldn't start"),
            RowState::Ready => self.phone.clone().unwrap_or_default(),
        }
    }

    /// What a screen reader hears after the row's title.
    pub(super) fn spoken(&self, active: bool) -> String {
        let subtitle = self.subtitle();
        let unread = crate::native_tray::unread_label(self.unread);
        [
            Some(subtitle).filter(|text| !text.is_empty()),
            unread,
            active.then(|| gettext("current account")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SwitcherState {
    pub(super) rows: Vec<SwitcherRow>,
    pub(super) active: Option<AccountId>,
    pub(super) active_label: String,
    pub(super) active_avatar: Option<std::path::PathBuf>,
    pub(super) unread_elsewhere: usize,
    pub(super) can_add: bool,
}

impl SwitcherState {
    /// The name stays fixed; who is signed in and unread chats elsewhere
    /// go in the description, so nothing is read twice.
    pub(super) fn button_label(&self) -> String {
        gettext("Switch Account")
    }

    fn active_name(&self) -> &str {
        self.rows
            .iter()
            .find(|row| Some(row.id) == self.active)
            .map_or(self.active_label.as_str(), |row| row.label.as_str())
    }

    fn unread_elsewhere_text(&self) -> Option<String> {
        let count = self.unread_elsewhere;
        (count > 0).then(|| {
            crate::i18n::ngettext(
                "{count} unread chat in other accounts",
                "{count} unread chats in other accounts",
                count,
            )
            .replace("{count}", &count.to_string())
        })
    }

    pub(super) fn tooltip(&self) -> String {
        let name = self.active_name();
        let mut tooltip = if name.is_empty() {
            gettext("Switch Account")
        } else {
            gettext("Switch Account — {name}").replace("{name}", name)
        };
        if let Some(unread) = self.unread_elsewhere_text() {
            tooltip.push('\n');
            tooltip.push_str(&unread);
        }
        tooltip
    }

    /// Who is signed in, and unread chats elsewhere, for screen readers.
    pub(super) fn spoken(&self) -> String {
        [
            Some(self.active_name().to_owned()).filter(|name| !name.is_empty()),
            self.unread_elsewhere_text(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

struct Widgets {
    button: gtk::MenuButton,
    avatar: adw::Avatar,
    dot: gtk::Box,
    list: gtk::ListBox,
    popover: gtk::Popover,
    on_switch: Box<dyn Fn(AccountId)>,
    on_add: Box<dyn Fn()>,
    on_profile: Box<dyn Fn()>,
}

pub(super) struct AccountSwitcher {
    pub(super) button: gtk::MenuButton,
    #[cfg(test)]
    list: gtk::ListBox,
    #[cfg(test)]
    popover: gtk::Popover,
    widgets: std::rc::Rc<Widgets>,
    shown: std::rc::Rc<std::cell::RefCell<Option<SwitcherState>>>,
    /// What to show once the open popover closes: rows are never rebuilt
    /// under the pointer or keyboard focus.
    deferred: std::rc::Rc<std::cell::RefCell<Option<SwitcherState>>>,
}

fn set_picture(avatar: &adw::Avatar, path: Option<&std::path::Path>) {
    let texture = path.and_then(crate::native_media_widgets::avatar_texture);
    avatar.set_custom_image(texture.as_ref());
}

impl AccountSwitcher {
    pub(super) fn new(
        on_switch: impl Fn(AccountId) + 'static,
        on_add: impl Fn() + 'static,
        on_profile: impl Fn() + 'static,
    ) -> Self {
        let avatar = adw::Avatar::new(24, None, true);
        let dot = gtk::Box::builder()
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            // Keeps the dot and its ring inside the button's round hover.
            .margin_top(1)
            .margin_end(1)
            .can_target(false)
            .visible(false)
            .build();
        dot.add_css_class("zaptide-account-dot");
        let overlay = gtk::Overlay::builder()
            .child(&avatar)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        overlay.add_overlay(&dot);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        list.add_css_class("navigation-sidebar");
        list.set_header_func(|row, _| {
            let separator = row
                .has_css_class("zaptide-add-account")
                .then(|| gtk::Separator::new(gtk::Orientation::Horizontal));
            row.set_header(separator.as_ref());
        });
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(360)
            .width_request(300)
            .build();
        let popover = gtk::Popover::builder().child(&scroller).build();
        let button = gtk::MenuButton::builder()
            .child(&overlay)
            .popover(&popover)
            .build();
        button.add_css_class("zaptide-account-button");
        button.set_halign(gtk::Align::Center);
        button.set_valign(gtk::Align::Center);
        button.add_css_class("circular");
        button.add_css_class("image-button");
        let widgets = std::rc::Rc::new(Widgets {
            button: button.clone(),
            avatar,
            dot,
            list: list.clone(),
            popover: popover.clone(),
            on_switch: Box::new(on_switch),
            on_add: Box::new(on_add),
            on_profile: Box::new(on_profile),
        });
        let shown = std::rc::Rc::new(std::cell::RefCell::new(None));
        let deferred: std::rc::Rc<std::cell::RefCell<Option<SwitcherState>>> =
            std::rc::Rc::default();
        {
            let list = list.clone();
            popover.connect_show(move |_| {
                let mut child = list.first_child();
                while let Some(row) = child {
                    if row.has_css_class("zaptide-active-account") {
                        row.grab_focus();
                        break;
                    }
                    child = row.next_sibling();
                }
            });
        }
        {
            let (widgets, shown, deferred) = (
                std::rc::Rc::downgrade(&widgets),
                shown.clone(),
                deferred.clone(),
            );
            popover.connect_closed(move |_| {
                if let (Some(widgets), Some(state)) = (widgets.upgrade(), deferred.take()) {
                    apply(&widgets, &state);
                    shown.replace(Some(state));
                }
            });
        }
        Self {
            button,
            #[cfg(test)]
            list,
            #[cfg(test)]
            popover,
            widgets,
            shown,
            deferred,
        }
    }

    /// Redraws only when what it shows changed, and never while open.
    pub(super) fn sync(&self, state: SwitcherState) {
        if self.shown.borrow().as_ref() == Some(&state) {
            self.deferred.take();
            return;
        }
        if self.widgets.popover.is_visible() {
            self.deferred.replace(Some(state));
            return;
        }
        apply(&self.widgets, &state);
        self.shown.replace(Some(state));
    }
}

fn apply(widgets: &std::rc::Rc<Widgets>, state: &SwitcherState) {
    widgets.avatar.set_text(Some(&state.active_label));
    set_picture(&widgets.avatar, state.active_avatar.as_deref());
    widgets.dot.set_visible(state.unread_elsewhere > 0);
    widgets.button.set_tooltip_text(Some(&state.tooltip()));
    widgets.button.update_property(&[
        gtk::accessible::Property::Label(&state.button_label()),
        gtk::accessible::Property::Description(&state.spoken()),
    ]);
    while let Some(row) = widgets.list.first_child() {
        widgets.list.remove(&row);
    }
    for account in &state.rows {
        widgets
            .list
            .append(&row(widgets, account, Some(account.id) == state.active));
    }
    if state.can_add {
        let add = adw::ActionRow::builder()
            .title(gettext("Add Account…"))
            .activatable(true)
            .css_classes(["zaptide-add-account"])
            .build();
        // Same column as the account pictures.
        let icon = gtk::Image::builder()
            .icon_name("list-add-symbolic")
            .width_request(32)
            .height_request(32)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        add.add_prefix(&icon);
        let weak = std::rc::Rc::downgrade(widgets);
        add.connect_activated(move |_| {
            if let Some(widgets) = weak.upgrade() {
                widgets.popover.popdown();
                (widgets.on_add)();
            }
        });
        widgets.list.append(&add);
    }
}

fn row(widgets: &std::rc::Rc<Widgets>, account: &SwitcherRow, active: bool) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(account.label.as_str())
        .subtitle(account.subtitle())
        .use_markup(false)
        .title_lines(1)
        .subtitle_lines(1)
        .activatable(!active)
        .build();
    if active {
        row.add_css_class("zaptide-active-account");
    }
    row.upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Description(
            &account.spoken(active),
        )]);
    let avatar = adw::Avatar::new(32, Some(&account.label), true);
    set_picture(&avatar, account.avatar.as_deref());
    // Like Fractal: the selected account's picture gets an accent ring and a
    // small check badge on its corner instead of a trailing check mark.
    let prefix = gtk::Overlay::builder()
        .child(&avatar)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    if active {
        prefix.add_css_class("zaptide-selected-avatar");
        let badge = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .pixel_size(11)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        badge.add_css_class("zaptide-accent-circle");
        prefix.add_overlay(&badge);
    }
    row.add_prefix(&prefix);
    if account.state == RowState::Ready {
        let settings = gtk::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text(gettext("Profile settings"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        settings.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Profile settings",
        ))]);
        let (weak, id) = (std::rc::Rc::downgrade(widgets), account.id);
        settings.connect_clicked(move |_| {
            if let Some(widgets) = weak.upgrade() {
                widgets.popover.popdown();
                if !active {
                    (widgets.on_switch)(id);
                }
                (widgets.on_profile)();
            }
        });
        row.add_suffix(&settings);
    }
    if account.unread > 0 {
        let unread = gtk::Label::builder()
            .label(account.unread.to_string())
            .valign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        unread.add_css_class("zaptide-unread-pill");
        row.add_suffix(&unread);
    }
    let (weak, id) = (std::rc::Rc::downgrade(widgets), account.id);
    row.connect_activated(move |_| {
        if let Some(widgets) = weak.upgrade() {
            widgets.popover.popdown();
            (widgets.on_switch)(id);
        }
    });
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "compile the catalogues with just locale first"]
    fn unread_counts_follow_selected_language() {
        const CHILD: &str = "ZAPTIDE_TEST_ACCOUNT_LANGUAGE";
        const TEST: &str =
            "application::account_switcher::tests::unread_counts_follow_selected_language";
        let languages = [
            (
                "es",
                crate::settings::Language::Spanish,
                "1 chat sin leer",
                "2 chats sin leer",
                "1 chat sin leer en otras cuentas",
                "2 chats sin leer en otras cuentas",
            ),
            (
                "pt_BR",
                crate::settings::Language::PortugueseBrazil,
                "1 conversa não lida",
                "2 conversas não lidas",
                "1 conversa não lida em outras contas",
                "2 conversas não lidas em outras contas",
            ),
            (
                "tr_TR",
                crate::settings::Language::Turkish,
                "1 okunmamış sohbet",
                "2 okunmamış sohbet",
                "Diğer hesaplarda 1 okunmamış sohbet",
                "Diğer hesaplarda 2 okunmamış sohbet",
            ),
        ];
        if let Ok(selected) = std::env::var(CHILD) {
            let (_, language, tray_one, tray_two, accounts_one, accounts_two) = languages
                .into_iter()
                .find(|(name, ..)| *name == selected)
                .unwrap();
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
            crate::i18n::select_catalog_for_test(&dir, language);
            assert_eq!(
                crate::native_tray::unread_label(1).as_deref(),
                Some(tray_one)
            );
            assert_eq!(
                crate::native_tray::unread_label(2).as_deref(),
                Some(tray_two)
            );
            let mut state = SwitcherState {
                unread_elsewhere: 1,
                ..Default::default()
            };
            assert_eq!(state.unread_elsewhere_text().as_deref(), Some(accounts_one));
            state.unread_elsewhere = 2;
            assert_eq!(state.unread_elsewhere_text().as_deref(), Some(accounts_two));
            return;
        }
        for (language, ..) in languages {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--ignored"])
                .env(CHILD, language)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        }
    }

    #[test]
    fn accessible_label_mentions_unread_elsewhere_without_relying_on_colour() {
        let mut state = SwitcherState::default();
        state.rows.push(SwitcherRow {
            id: AccountId(1),
            label: "Work".into(),
            ..Default::default()
        });
        state.active = Some(AccountId(1));
        assert_eq!(state.button_label(), "Switch Account");
        assert_eq!(state.tooltip(), "Switch Account — Work");
        state.unread_elsewhere = 2;
        assert_eq!(state.button_label(), "Switch Account");
        assert_eq!(state.spoken(), "Work, 2 unread chats in other accounts");
    }

    /// Renders the sidebar header with the account button, and the
    /// popover's list, to PNGs under `$RENDER_DIR`, light and dark, at the
    /// narrowest supported width. Run under a display, e.g. broadway:
    /// `gtk4-broadwayd :5 & GDK_BACKEND=broadway BROADWAY_DISPLAY=:5
    /// RENDER_DIR=/tmp/r cargo test --lib render_account_switcher -- --ignored`.
    #[test]
    #[ignore = "needs a display"]
    fn render_account_switcher() {
        use gtk4::prelude::*;
        gtk::init().unwrap();
        adw::init().unwrap();
        let dir = std::path::PathBuf::from(std::env::var("RENDER_DIR").expect("RENDER_DIR"));
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("../../data/style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let one = SwitcherState {
            rows: vec![SwitcherRow {
                id: AccountId(1),
                label: "Alice Example".into(),
                phone: Some("+1 555 0100".into()),
                ..Default::default()
            }],
            active: Some(AccountId(1)),
            active_label: "Alice Example".into(),
            can_add: true,
            ..Default::default()
        };
        let mut two = one.clone();
        two.rows.push(SwitcherRow {
            id: AccountId(2),
            label: "Work".into(),
            phone: Some("+1 555 0199".into()),
            unread: 3,
            ..Default::default()
        });
        two.rows.push(SwitcherRow {
            id: AccountId(3),
            label: "Old phone".into(),
            phone: Some("+1 555 0142".into()),
            state: RowState::SignedOut,
            ..Default::default()
        });
        two.unread_elsewhere = 3;
        let context = gtk::glib::MainContext::default();
        let render = |name: &str, child: &gtk::Widget, width: i32| {
            let window = adw::Window::builder()
                .default_width(width)
                .content(child)
                .build();
            window.present();
            let end = std::time::Instant::now() + std::time::Duration::from_millis(400);
            while std::time::Instant::now() < end {
                context.iteration(false);
            }
            let paintable = gtk::WidgetPaintable::new(Some(&window));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(
                &snapshot,
                f64::from(window.width()),
                f64::from(window.height()),
            );
            let node = snapshot.to_node().unwrap();
            let texture = window
                .native()
                .unwrap()
                .renderer()
                .unwrap()
                .render_texture(&node, None);
            let path = dir.join(format!("{name}.png"));
            std::fs::write(&path, texture.save_to_png_bytes()).unwrap();
            window.close();
        };
        for (scheme_name, scheme) in [
            ("light", adw::ColorScheme::ForceLight),
            ("dark", adw::ColorScheme::ForceDark),
        ] {
            adw::StyleManager::default().set_color_scheme(scheme);
            for (count, state) in [("one", &one), ("two", &two)] {
                let switcher = AccountSwitcher::new(|_| {}, || {}, || {});
                switcher.sync(state.clone());
                assert_eq!(
                    switcher.button.tooltip_text().as_deref(),
                    Some(state.tooltip().as_str())
                );
                let header = adw::HeaderBar::new();
                header.set_title_widget(Some(&adw::WindowTitle::new("ZapTide", "")));
                header.pack_start(&switcher.button);
                header.pack_start(&gtk::Button::from_icon_name("chat-message-new-symbolic"));
                header.pack_end(
                    &gtk::MenuButton::builder()
                        .icon_name("open-menu-symbolic")
                        .build(),
                );
                let page = adw::ToolbarView::new();
                page.add_top_bar(&header);
                page.set_content(Some(&gtk::Label::new(Some("Chats"))));
                render(
                    &format!("header-{count}-{scheme_name}"),
                    page.upcast_ref(),
                    360,
                );
                switcher.popover.set_child(None::<&gtk::Widget>);
                let list = gtk::Box::builder()
                    .margin_top(12)
                    .margin_bottom(12)
                    .margin_start(12)
                    .margin_end(12)
                    .build();
                list.append(&switcher.list);
                render(
                    &format!("popover-{count}-{scheme_name}"),
                    list.upcast_ref(),
                    320,
                );
            }
        }
    }

    #[test]
    fn screen_readers_hear_who_is_signed_in_and_the_unread_count() {
        let mut state = SwitcherState {
            rows: vec![SwitcherRow {
                id: AccountId(1),
                label: "Work".into(),
                ..Default::default()
            }],
            active: Some(AccountId(1)),
            ..Default::default()
        };
        assert_eq!(state.spoken(), "Work");
        state.unread_elsewhere = 1;
        assert_eq!(state.spoken(), "Work, 1 unread chat in other accounts");
        assert_eq!(
            state.tooltip(),
            "Switch Account — Work\n1 unread chat in other accounts"
        );
        let row = SwitcherRow {
            phone: Some("+1 555 0100".into()),
            unread: 3,
            ..Default::default()
        };
        assert_eq!(
            row.spoken(true),
            "+1 555 0100, 3 unread chats, current account"
        );
        assert_eq!(SwitcherRow::default().spoken(false), "");
    }

    #[test]
    fn row_subtitle_says_when_an_account_cannot_be_used() {
        let mut row = SwitcherRow {
            phone: Some("+1 555 0100".into()),
            ..Default::default()
        };
        assert_eq!(row.subtitle(), "+1 555 0100");
        row.state = RowState::SignedOut;
        assert_eq!(row.subtitle(), "Signed out");
        row.state = RowState::Failed;
        assert_eq!(row.subtitle(), "Couldn't start");
    }
}
