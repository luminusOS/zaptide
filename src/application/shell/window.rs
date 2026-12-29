use adw::{prelude::*, subclass::prelude::*};
use gtk4::{self as gtk, gio, glib, prelude::*};
use libadwaita as adw;

use crate::{i18n::gettext, settings::WindowSize};

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/luminusos/ZapTide/ui/shell/window.ui")]
    pub struct ZapTideWindow {
        #[template_child]
        pub(super) toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub(super) page_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) link_slot: TemplateChild<adw::Bin>,
        #[template_child]
        pub(super) main_split_view: TemplateChild<adw::NavigationSplitView>,
        #[template_child]
        pub(super) sidebar_page: TemplateChild<adw::NavigationPage>,
        #[template_child]
        pub(super) content_page: TemplateChild<adw::NavigationPage>,
        #[template_child]
        pub(super) content_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) media_viewer_host: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) status_viewer_host: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) live_call_slot: TemplateChild<adw::Bin>,
        #[template_child]
        pub(super) calls_slot: TemplateChild<adw::Bin>,
        #[template_child]
        pub(super) conversation_view: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub(super) conversation_title: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) conversation_avatar: TemplateChild<adw::Avatar>,
        #[template_child]
        pub(super) conversation_name: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) conversation_subtitle: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) chat_menu_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) video_call_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) voice_call_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) connection_banner: TemplateChild<adw::Banner>,
        #[template_child]
        pub(super) conversation_body: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) pinned_bar: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) pinned_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) transcript_slot: TemplateChild<adw::Bin>,
        #[template_child]
        pub(super) typing_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub(super) typing_avatar: TemplateChild<adw::Avatar>,
        #[template_child]
        pub(super) typing_bubble: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) composer_slot: TemplateChild<adw::Bin>,
        #[template_child]
        pub(super) channel_follow_bar: TemplateChild<gtk::CenterBox>,
        #[template_child]
        pub(super) channel_follow_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) selection_bar: TemplateChild<gtk::CenterBox>,
        #[template_child]
        pub(super) selection_cancel_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) selection_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) selection_forward_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) selection_forward_content: TemplateChild<adw::ButtonContent>,
        #[template_child]
        pub(super) drop_hint: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub(super) drop_status_page: TemplateChild<adw::StatusPage>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ZapTideWindow {
        const NAME: &'static str = "ZapTideWindow";
        type Type = super::ZapTideWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            super::super::runtime::ensure_resources_registered();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ZapTideWindow {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().connect_maximized_notify(|window| {
                let (width, height) = if window.is_maximized() {
                    (
                        super::super::MIN_MAXIMIZED_WIDTH,
                        super::super::MIN_MAXIMIZED_HEIGHT,
                    )
                } else {
                    (super::super::MIN_WIDTH, super::super::MIN_HEIGHT)
                };
                window.set_size_request(width, height);
            });
            self.content_page.set_title(&gettext("Chat"));
            self.conversation_title
                .set_tooltip_text(Some(&gettext("Chat details")));
            self.chat_menu_button
                .set_tooltip_text(Some(&gettext("Chat menu")));
            let video = gettext("Start video call");
            self.video_call_button.set_tooltip_text(Some(&video));
            self.video_call_button
                .update_property(&[gtk::accessible::Property::Label(&video)]);
            let voice = gettext("Start voice call");
            self.voice_call_button.set_tooltip_text(Some(&voice));
            self.voice_call_button
                .update_property(&[gtk::accessible::Property::Label(&voice)]);
            self.connection_banner
                .set_title(&gettext("Connection lost"));
            self.pinned_bar
                .set_tooltip_text(Some(&gettext("Go to pinned message")));
            self.channel_follow_button.set_label(&gettext("Follow"));
            self.selection_cancel_button.set_label(&gettext("Cancel"));
            self.selection_forward_button
                .set_tooltip_text(Some(&gettext("Forward selected messages")));
            self.selection_forward_content
                .set_label(&gettext("Forward"));
            self.drop_status_page
                .set_title(&gettext("Drop Files to Attach"));
            self.drop_status_page.set_description(Some(
                "Photos and files are added to your message, so you can write a caption before sending",
            ));
            self.conversation_subtitle.connect_label_notify(|subtitle| {
                let text = subtitle.label();
                // GTK drops announcements from widgets a screen reader has not
                // reached, and focus always leads it through the content.
                if !text.is_empty()
                    && let Some(content) = subtitle.ancestor(adw::ToastOverlay::static_type())
                {
                    content.announce(&text, gtk::AccessibleAnnouncementPriority::Medium);
                }
            });
        }
    }

    impl WidgetImpl for ZapTideWindow {}
    impl WindowImpl for ZapTideWindow {}
    impl ApplicationWindowImpl for ZapTideWindow {}
    impl AdwApplicationWindowImpl for ZapTideWindow {}
}

glib::wrapper! {
    pub struct ZapTideWindow(ObjectSubclass<imp::ZapTideWindow>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
            gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl ZapTideWindow {
    pub(super) fn new(app: &adw::Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }

    /// The size to restore later. GTK keeps the default size at the last one
    /// the window had before it was maximized.
    pub(in crate::application) fn remembered_size(&self) -> WindowSize {
        let (width, height) = self.default_size();
        WindowSize {
            width,
            height,
            maximized: self.is_maximized(),
        }
    }

    pub(super) fn restore_size(&self, size: WindowSize) {
        self.set_default_size(
            size.width.max(super::MIN_WIDTH),
            size.height.max(super::MIN_HEIGHT),
        );
        if size.maximized {
            self.maximize();
        }
    }

    pub(super) fn page_stack(&self) -> gtk::Stack {
        self.imp().page_stack.get()
    }

    pub(super) fn link_slot(&self) -> adw::Bin {
        self.imp().link_slot.get()
    }

    pub(super) fn main_split_view(&self) -> adw::NavigationSplitView {
        self.imp().main_split_view.get()
    }

    pub(super) fn sidebar_page(&self) -> adw::NavigationPage {
        self.imp().sidebar_page.get()
    }

    pub(super) fn content_stack(&self) -> gtk::Stack {
        self.imp().content_stack.get()
    }

    pub(super) fn media_viewer_host(&self) -> gtk::Box {
        self.imp().media_viewer_host.get()
    }

    pub(super) fn status_viewer_host(&self) -> gtk::Box {
        self.imp().status_viewer_host.get()
    }

    pub(super) fn live_call_slot(&self) -> adw::Bin {
        self.imp().live_call_slot.get()
    }

    pub(super) fn calls_slot(&self) -> adw::Bin {
        self.imp().calls_slot.get()
    }

    pub(super) fn conversation_view(&self) -> adw::ToolbarView {
        self.imp().conversation_view.get()
    }

    pub(super) fn conversation_title(&self) -> gtk::Button {
        self.imp().conversation_title.get()
    }

    pub(super) fn conversation_avatar(&self) -> adw::Avatar {
        self.imp().conversation_avatar.get()
    }

    pub(super) fn conversation_name(&self) -> gtk::Label {
        self.imp().conversation_name.get()
    }

    pub(super) fn conversation_subtitle(&self) -> gtk::Label {
        self.imp().conversation_subtitle.get()
    }

    pub(super) fn chat_menu_button(&self) -> gtk::MenuButton {
        self.imp().chat_menu_button.get()
    }

    pub(super) fn video_call_button(&self) -> gtk::Button {
        self.imp().video_call_button.get()
    }

    pub(super) fn voice_call_button(&self) -> gtk::Button {
        self.imp().voice_call_button.get()
    }

    pub(super) fn connection_banner(&self) -> adw::Banner {
        self.imp().connection_banner.get()
    }

    pub(super) fn conversation_body(&self) -> gtk::Box {
        self.imp().conversation_body.get()
    }

    pub(super) fn pinned_bar(&self) -> gtk::Button {
        self.imp().pinned_bar.get()
    }

    pub(super) fn pinned_label(&self) -> gtk::Label {
        self.imp().pinned_label.get()
    }

    pub(super) fn transcript_slot(&self) -> adw::Bin {
        self.imp().transcript_slot.get()
    }

    pub(super) fn typing_revealer(&self) -> gtk::Revealer {
        self.imp().typing_revealer.get()
    }

    pub(super) fn typing_avatar(&self) -> adw::Avatar {
        self.imp().typing_avatar.get()
    }

    pub(super) fn typing_bubble(&self) -> gtk::Box {
        self.imp().typing_bubble.get()
    }

    pub(super) fn composer_slot(&self) -> adw::Bin {
        self.imp().composer_slot.get()
    }

    pub(super) fn channel_follow_bar(&self) -> gtk::CenterBox {
        self.imp().channel_follow_bar.get()
    }

    pub(super) fn channel_follow_button(&self) -> gtk::Button {
        self.imp().channel_follow_button.get()
    }

    pub(super) fn selection_bar(&self) -> gtk::CenterBox {
        self.imp().selection_bar.get()
    }

    pub(super) fn selection_cancel_button(&self) -> gtk::Button {
        self.imp().selection_cancel_button.get()
    }

    pub(super) fn selection_label(&self) -> gtk::Label {
        self.imp().selection_label.get()
    }

    pub(super) fn selection_forward_button(&self) -> gtk::Button {
        self.imp().selection_forward_button.get()
    }

    pub(super) fn drop_hint(&self) -> gtk::Revealer {
        self.imp().drop_hint.get()
    }
}
