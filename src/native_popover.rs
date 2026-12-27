//! Popovers that fit a phone held sideways.
//!
//! GTK opens a popover on the other side of its button only when all of it fits
//! there. One that fits on neither side is cut, or squeezed into the few pixels
//! left on the first. A maximized window is as large as the display, so there a
//! popover asks for no more than the roomier side has, and scrolls the rest.

use std::cell::Cell;

use relm4::adw::{self, prelude::*};
use relm4::gtk::{self, glib, graphene, subclass::prelude::*};

/// Arrow, padding and border of a popover.
const CHROME: i32 = 32;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PopoverLayout {
        pub(super) size: Cell<(i32, i32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PopoverLayout {
        const NAME: &'static str = "ZapTidePopoverLayout";
        type Type = super::PopoverLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for PopoverLayout {}

    impl LayoutManagerImpl for PopoverLayout {
        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some(child) = widget.first_child() else {
                return (0, 0, -1, -1);
            };
            let (min, natural, _, _) = child.measure(orientation, for_size);
            let (width, height) = self.size.get();
            let natural = if orientation == gtk::Orientation::Horizontal {
                natural.max(width)
            } else {
                let natural = natural.max(height);
                widget
                    .ancestor(gtk::Popover::static_type())
                    .and_downcast()
                    .and_then(|popover| room(&popover))
                    .map_or(natural, |room| natural.min(room))
            };
            (min, natural.max(min), -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(child) = widget.first_child() {
                child.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct PopoverLayout(ObjectSubclass<imp::PopoverLayout>)
        @extends gtk::LayoutManager;
}

/// Height the popover can have on the roomier side of what it points to, where
/// it cannot leave the window.
fn room(popover: &gtk::Popover) -> Option<i32> {
    let parent = popover.parent()?;
    let window = parent.root().and_downcast::<gtk::Window>()?;
    if !window.is_maximized() && !window.is_fullscreen() {
        return None;
    }
    let (_, target) = popover.pointing_to();
    let corner = graphene::Point::new(target.x() as f32, target.y() as f32);
    let above = parent.compute_point(&window, &corner)?.y() as i32;
    let below = window.height() - above - target.height();
    Some(above.max(below) - CHROME)
}

/// Content for a popover that opens at `width` by `height`, or larger if it
/// needs to, and can shrink to the minimum size of `content`.
pub(crate) fn sized(content: &impl IsA<gtk::Widget>, width: i32, height: i32) -> adw::Bin {
    let layout: PopoverLayout = glib::Object::new();
    layout.imp().size.set((width, height));
    let bin = adw::Bin::builder()
        .child(content)
        .layout_manager(&layout)
        .build();
    // The window can have another size the next time it opens.
    bin.connect_unmap(|bin| bin.queue_resize());
    bin
}

/// Lets the content of a popover scroll.
pub(crate) fn scroll(popover: &gtk::Popover) {
    let content = popover.child();
    popover.set_child(None::<&gtk::Widget>);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .build();
    scroller.set_child(content.as_ref());
    popover.set_child(Some(&sized(&scroller, 0, 0)));
}

/// Fits a context menu before it opens. Its content already scrolls.
pub(crate) fn fit_menu(menu: &gtk::PopoverMenu) {
    if let Some(scroller) = menu.child().and_downcast::<gtk::ScrolledWindow>() {
        scroller.set_max_content_height(room(menu.upcast_ref()).unwrap_or(-1).max(-1));
    }
}
