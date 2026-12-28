use std::cell::Cell;

use gtk4::{self as gtk, glib, subclass::prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FlexibleWidth {
        pub(super) size: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FlexibleWidth {
        const NAME: &'static str = "ZapTideFlexibleWidth";
        type Type = super::FlexibleWidth;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for FlexibleWidth {}

    impl LayoutManagerImpl for FlexibleWidth {
        fn measure(
            &self,
            _widget: &gtk::Widget,
            orientation: gtk::Orientation,
            _for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let (width, height) = self.size.get();
            if orientation == gtk::Orientation::Horizontal {
                (width / 5, width, -1, -1)
            } else {
                (height, height, -1, -1)
            }
        }

        fn allocate(&self, _widget: &gtk::Widget, _width: i32, _height: i32, _baseline: i32) {}
    }
}

glib::wrapper! {
    /// Lays out a picture, video or waveform at a fixed height and a width that
    /// gives way in a narrow window. A row's minimum width is also that of the
    /// window's content, so media that cannot narrow pushes the end of the
    /// header out of view.
    ///
    /// The height does not follow the width: a list gives rows their minimum
    /// height, which GTK boxes work out as for text, taller when narrower.
    pub struct FlexibleWidth(ObjectSubclass<imp::FlexibleWidth>)
        @extends gtk::LayoutManager;
}

impl FlexibleWidth {
    pub(super) fn new(width: i32, height: i32) -> Self {
        let layout: Self = glib::Object::new();
        layout.imp().size.set((width, height));
        layout
    }
}
