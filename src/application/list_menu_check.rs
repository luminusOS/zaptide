use gtk4::{self as gtk, glib, subclass::prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ListMenuCheck;

    #[glib::object_subclass]
    impl ObjectSubclass for ListMenuCheck {
        const NAME: &'static str = "ZapTideListMenuCheck";
        type Type = super::ListMenuCheck;
        type ParentType = gtk::CheckButton;
    }

    impl ObjectImpl for ListMenuCheck {}
    impl WidgetImpl for ListMenuCheck {}

    impl CheckButtonImpl for ListMenuCheck {
        fn activate(&self) {}
    }
}

glib::wrapper! {
    pub struct ListMenuCheck(ObjectSubclass<imp::ListMenuCheck>)
        @extends gtk::CheckButton, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Actionable;
}

impl ListMenuCheck {
    pub(super) fn new() -> Self {
        glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::MenuItemCheckbox)
            .build()
    }
}
