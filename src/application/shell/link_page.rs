use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use adw::subclass::prelude::*;
use gtk4::{self as gtk, gdk, gio, glib, prelude::*};
use libadwaita as adw;

use crate::backend::LinkStatus;
use crate::i18n::gettext;

fn entering_phone(state: &LinkPageState) -> bool {
    state.phone_linking && state.pair_code().is_none()
}

fn page_title(state: &LinkPageState) -> String {
    if entering_phone(state) {
        gettext("Link with phone number")
    } else {
        state.title.clone()
    }
}

fn page_status(state: &LinkPageState) -> String {
    if entering_phone(state) && !state.pairing_requested() {
        gettext(
            "Choose your country and enter your phone number. WhatsApp will send a code to type on your phone.",
        )
    } else {
        state.status.clone()
    }
}

fn toggle_label(state: &LinkPageState) -> String {
    if state.phone_linking || state.pairing_requested() || state.pair_code().is_some() {
        gettext("Use QR Code Instead")
    } else {
        gettext("Link With Phone Number")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct LinkPageState {
    pub(super) link: LinkStatus,
    pub(super) title: String,
    pub(super) status: String,
    pub(super) qr_texture: Option<gdk::Texture>,
    pub(super) phone_linking: bool,
    pub(super) busy: bool,
    /// Another account exists to go back to.
    pub(super) can_cancel: bool,
}

impl Default for LinkPageState {
    fn default() -> Self {
        Self {
            link: LinkStatus::Starting,
            title: String::new(),
            status: String::new(),
            qr_texture: None,
            phone_linking: false,
            busy: false,
            can_cancel: false,
        }
    }
}

impl LinkPageState {
    fn pair_code(&self) -> Option<&str> {
        match &self.link {
            LinkStatus::Unlinked {
                pair_code: Some(code),
                ..
            } => Some(code),
            _ => None,
        }
    }

    fn pairing_requested(&self) -> bool {
        matches!(
            self.link,
            LinkStatus::Unlinked {
                pairing_phone: Some(_),
                ..
            }
        )
    }
}

pub(super) struct LinkPageInit {
    /// Reaches the other accounts when this one cannot be used.
    pub(super) account_button: gtk::MenuButton,
    pub(super) state: LinkPageState,
    pub(super) menu: gio::Menu,
}

#[derive(Debug)]
pub(super) enum LinkPageOutput {
    PairWithPhone(String),
    TogglePhoneLinking,
    CopyPairCode,
    CopyLogs,
    ReportIssue,
    Reconnect,
    Cancel,
}

type OutputCallback = Rc<dyn Fn(LinkPageOutput)>;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/luminusos/ZapTide/ui/shell/link-page.ui")]
    pub struct LinkPage {
        #[template_child]
        pub(super) toolbar_view: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub(super) header_bar: TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub(super) cancel_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) menu_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) title_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) status_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) qr_picture: TemplateChild<gtk::Picture>,
        #[template_child]
        pub(super) pair_code_box: TemplateChild<adw::WrapBox>,
        #[template_child]
        pub(super) pair_code_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) copy_code_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) busy_spinner: TemplateChild<adw::Spinner>,
        #[template_child]
        pub(super) phone_form: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) phone_row: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) phone_entry: TemplateChild<gtk::Entry>,
        #[template_child]
        pub(super) get_code_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) toggle_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) retry_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) error_actions: TemplateChild<adw::WrapBox>,
        #[template_child]
        pub(super) copy_logs_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) copy_logs_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) report_issue_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) report_issue_content: TemplateChild<adw::ButtonContent>,

        pub(super) state: RefCell<LinkPageState>,
        pub(super) can_cancel: Rc<Cell<bool>>,
        pub(super) on_output: OnceCell<OutputCallback>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LinkPage {
        const NAME: &'static str = "ZapTideLinkPage";
        type Type = super::LinkPage;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            super::super::runtime::ensure_resources_registered();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for LinkPage {
        fn constructed(&self) {
            self.parent_constructed();
            self.cancel_button.set_label(&gettext("Cancel"));
            self.menu_button
                .set_tooltip_text(Some(&gettext("Main menu")));
            self.qr_picture
                .set_alternative_text(Some(&gettext("WhatsApp device-linking QR code")));
            self.copy_code_button
                .set_tooltip_text(Some(&gettext("Copy Code")));
            self.phone_entry
                .set_placeholder_text(Some(&gettext("Phone number")));
            self.get_code_button.set_label(&gettext("Get Code"));
            self.retry_button.set_label(&gettext("Try Again"));
            self.copy_logs_content.set_label(&gettext("Copy Logs"));
            self.report_issue_content
                .set_label(&gettext("Report Issue"));
            self.status_label
                .connect_notify_local(Some("label"), |widget, _| {
                    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                        let text = label.label();
                        if !text.is_empty() {
                            label.announce(&text, gtk::AccessibleAnnouncementPriority::Medium);
                        }
                    }
                });
        }
    }

    impl WidgetImpl for LinkPage {}
    impl BinImpl for LinkPage {}
}

glib::wrapper! {
    pub struct LinkPage(ObjectSubclass<imp::LinkPage>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl LinkPage {
    pub(super) fn new(init: LinkPageInit, on_output: impl Fn(LinkPageOutput) + 'static) -> Self {
        let page: Self = glib::Object::new();
        let imp = page.imp();
        let emit: OutputCallback = Rc::new(on_output);
        let _ = imp.on_output.set(emit.clone());

        imp.header_bar.remove(&*imp.cancel_button);
        imp.header_bar.pack_start(&init.account_button);
        imp.header_bar.pack_start(&*imp.cancel_button);
        imp.menu_button.set_menu_model(Some(&init.menu));

        let country_picker = super::country_picker();
        imp.phone_row.prepend(&country_picker);

        imp.cancel_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(LinkPageOutput::Cancel)
        });
        imp.copy_code_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(LinkPageOutput::CopyPairCode)
        });
        imp.phone_entry.connect_activate({
            let emit = emit.clone();
            let country_picker = country_picker.clone();
            move |entry| {
                let phone = super::international_phone(&country_picker, entry);
                emit(LinkPageOutput::PairWithPhone(phone));
            }
        });
        imp.get_code_button.connect_clicked({
            let emit = emit.clone();
            let phone_entry = imp.phone_entry.get();
            move |_| {
                let phone = super::international_phone(&country_picker, &phone_entry);
                emit(LinkPageOutput::PairWithPhone(phone));
            }
        });
        imp.toggle_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(LinkPageOutput::TogglePhoneLinking)
        });
        imp.retry_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(LinkPageOutput::Reconnect)
        });
        imp.copy_logs_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(LinkPageOutput::CopyLogs)
        });
        imp.report_issue_button.connect_clicked({
            let emit = emit.clone();
            move |_| emit(LinkPageOutput::ReportIssue)
        });

        let escape = gtk::EventControllerKey::new();
        // Bubble: a focused field or open menu uses Escape first.
        escape.set_propagation_phase(gtk::PropagationPhase::Bubble);
        let can_cancel = imp.can_cancel.clone();
        escape.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape && can_cancel.get() {
                emit(LinkPageOutput::Cancel);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        page.add_controller(escape);

        page.apply_state(init.state);
        page
    }

    pub(super) fn toolbar_view(&self) -> adw::ToolbarView {
        self.imp().toolbar_view.get()
    }

    pub(super) fn is_synced(&self, state: &LinkPageState) -> bool {
        *self.imp().state.borrow() == *state
    }

    pub(super) fn sync(&self, state: LinkPageState) {
        if self.is_synced(&state) {
            return;
        }
        self.apply_state(state);
    }

    fn apply_state(&self, state: LinkPageState) {
        let imp = self.imp();
        imp.can_cancel.set(state.can_cancel);
        imp.cancel_button.set_visible(state.can_cancel);
        imp.title_label.set_label(&page_title(&state));
        imp.status_label.set_label(&page_status(&state));
        imp.qr_picture
            .set_visible(state.qr_texture.is_some() && !state.phone_linking);
        imp.qr_picture.set_paintable(state.qr_texture.as_ref());
        imp.pair_code_box.set_visible(state.pair_code().is_some());
        imp.pair_code_label
            .set_label(state.pair_code().unwrap_or_default());
        imp.busy_spinner.set_visible(state.busy);
        imp.phone_form.set_visible(
            state.phone_linking && state.pair_code().is_none() && !state.pairing_requested(),
        );
        imp.toggle_button
            .set_visible(matches!(state.link, LinkStatus::Unlinked { .. }));
        imp.toggle_button.set_label(&toggle_label(&state));
        imp.retry_button.set_visible(matches!(
            state.link,
            LinkStatus::Failed(_)
                | LinkStatus::LoggedOut
                | LinkStatus::AccountLocked
                | LinkStatus::TemporarilyBanned { .. }
                | LinkStatus::Disconnected { .. }
        ));
        imp.error_actions
            .set_visible(matches!(state.link, LinkStatus::Failed(_)));
        *imp.state.borrow_mut() = state;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(
        phone_linking: bool,
        pairing_phone: Option<&str>,
        pair_code: Option<&str>,
    ) -> LinkPageState {
        LinkPageState {
            link: LinkStatus::Unlinked {
                qr: None,
                pair_code: pair_code.map(str::to_owned),
                pairing_phone: pairing_phone.map(str::to_owned),
            },
            title: "Link this computer".into(),
            status: "Waiting for WhatsApp to provide a QR code.".into(),
            qr_texture: None,
            phone_linking,
            busy: false,
            can_cancel: false,
        }
    }

    #[test]
    fn qr_page_keeps_the_link_status_text() {
        let qr = state(false, None, None);
        assert_eq!(page_title(&qr), "Link this computer");
        assert_eq!(
            page_status(&qr),
            "Waiting for WhatsApp to provide a QR code."
        );
        assert_eq!(toggle_label(&qr), "Link With Phone Number");
    }

    #[test]
    fn phone_form_replaces_the_text_until_a_code_arrives() {
        let entering = state(true, None, None);
        assert_eq!(page_title(&entering), "Link with phone number");
        assert!(page_status(&entering).starts_with("Choose your country"));
        assert_eq!(toggle_label(&entering), "Use QR Code Instead");

        let requested = state(true, Some("5491123456789"), None);
        assert_eq!(page_title(&requested), "Link with phone number");
        assert_eq!(page_status(&requested), requested.status);

        let code = state(true, Some("5491123456789"), Some("ABCD-EFGH"));
        assert_eq!(page_title(&code), code.title);
        assert_eq!(toggle_label(&code), "Use QR Code Instead");
    }
}
