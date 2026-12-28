use adw::subclass::prelude::*;
use gtk4::{self as gtk, glib, prelude::*};
use libadwaita as adw;

use super::*;
use crate::application::list_view::ListRowItem;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/org/luminusos/ZapTide/ui/rows/chat-row.ui")]
    pub struct ChatRowWidget {
        #[template_child]
        pub(super) avatar: TemplateChild<adw::Avatar>,
        #[template_child]
        pub(super) details: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) name: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) muted: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) pinned: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) unread: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) preview_row: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) status_icon: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) preview: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) list_labels: TemplateChild<adw::WrapBox>,
        #[template_child]
        pub(super) archived_entry: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) archived_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) archived_count: TemplateChild<gtk::Label>,

        pub(super) status: std::cell::OnceCell<gtk::DrawingArea>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ChatRowWidget {
        const NAME: &'static str = "ZapTideChatRow";
        type Type = super::ChatRowWidget;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            super::super::runtime::ensure_resources_registered();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ChatRowWidget {
        fn constructed(&self) {
            self.parent_constructed();
            self.muted
                .update_property(&[gtk::accessible::Property::Label("Muted")]);
            self.pinned
                .update_property(&[gtk::accessible::Property::Label("Pinned")]);
            let status = delivery_ticks();
            status.set_visible(false);
            self.preview_row.prepend(&status);
            let _ = self.status.set(status);
        }
    }

    impl WidgetImpl for ChatRowWidget {}
    impl BoxImpl for ChatRowWidget {}
}

glib::wrapper! {
    pub struct ChatRowWidget(ObjectSubclass<imp::ChatRowWidget>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl ChatRowWidget {
    fn new() -> Self {
        glib::Object::new()
    }

    fn bind_row(&self, row: &ChatRow) {
        let imp = self.imp();
        // Named by chat, so `mark_open_chat` can find the bound row.
        self.set_widget_name(&row.id);
        // Not on the list's row: restyling it while binding rebinds rows.
        if row.open {
            self.add_css_class("zaptide-chat-open");
        } else {
            self.remove_css_class("zaptide-chat-open");
        }
        let entry = match row.kind {
            ChatRowKind::ArchivedEntry { unread } => Some(unread),
            ChatRowKind::Chat => None,
        };
        imp.avatar.set_visible(entry.is_none());
        imp.details.set_visible(entry.is_none());
        imp.archived_entry.set_visible(entry.is_some());
        if let Some(unread) = entry {
            self.add_css_class("zaptide-archived-entry");
            imp.archived_label.set_label(&row.name);
            imp.archived_count.set_visible(unread > 0);
            imp.archived_count.set_label(&unread.to_string());
            imp.archived_count
                .update_property(&[gtk::accessible::Property::Label(
                    &crate::i18n::ngettext(
                        "{count} archived chat with unread messages",
                        "{count} archived chats with unread messages",
                        unread,
                    )
                    .replace("{count}", &unread.to_string()),
                )]);
            return;
        }
        self.remove_css_class("zaptide-archived-entry");
        imp.name.set_label(&row.name);
        imp.preview.set_label(&row.preview);
        while let Some(child) = imp.list_labels.first_child() {
            imp.list_labels.remove(&child);
        }
        for tag in &row.list_labels {
            let label = gtk::Label::builder()
                .label(&tag.name)
                .tooltip_text(&tag.name)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(28)
                .css_classes(["zaptide-list-chip"])
                .build();
            label.add_css_class(crate::model::list_color::list_color_class(tag.slot));
            label.update_property(&[gtk::accessible::Property::Label(&tag.name)]);
            imp.list_labels.append(&label);
        }
        imp.list_labels.set_visible(!row.list_labels.is_empty());
        let (glyph, icon, read) = delivery_mark(row.delivery);
        let status = imp.status.get().expect("delivery ticks initialized");
        set_delivery_ticks(status, glyph);
        if read {
            status.add_css_class("read");
        } else {
            status.remove_css_class("read");
        }
        imp.status_icon.set_icon_name(icon);
        imp.status_icon.set_visible(icon.is_some());
        if row.delivery == crate::model::Delivery::Failed {
            imp.status_icon.add_css_class("zaptide-delivery-failed");
        } else {
            imp.status_icon.remove_css_class("zaptide-delivery-failed");
        }
        imp.pinned.set_visible(row.pinned);
        imp.muted.set_visible(row.muted);
        imp.unread.set_visible(row.unread.is_some());
        if row.quiet {
            imp.unread.add_css_class("muted");
        } else {
            imp.unread.remove_css_class("muted");
        }
        if let Some(unread) = &row.unread {
            imp.unread.set_label(unread);
            if unread.is_empty() {
                imp.unread.add_css_class("reminder");
                imp.unread
                    .update_property(&[gtk::accessible::Property::Label(&crate::i18n::gettext(
                        "Marked as unread",
                    ))]);
            } else {
                imp.unread.remove_css_class("reminder");
                imp.unread.reset_property(gtk::AccessibleProperty::Label);
            }
        }
        imp.avatar.set_text(Some(&row.name));
        let image = row
            .avatar
            .as_deref()
            .and_then(super::dialogs::cached_texture);
        imp.avatar.set_custom_image(image.as_ref());
    }
}

impl ListRowItem for ChatRow {
    type Root = ChatRowWidget;
    type Widgets = ();

    fn setup(_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        (ChatRowWidget::new(), ())
    }

    fn bind(&mut self, _widgets: &mut Self::Widgets, root: &mut Self::Root) {
        root.bind_row(self);
    }
}
