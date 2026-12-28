//! A bubble's place in its conversation, as in Meron: as wide as its text, up
//! to a share of the conversation, on its writer's side.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// How much of the conversation's width a bubble takes at most.
const SHARE: f64 = 0.7;

mod imp {
    use super::*;
    use std::cell::Cell;

    #[derive(Default)]
    pub struct Side {
        /// On the side a line ends on: one's own.
        pub at_end: Cell<bool>,
        /// How wide the bubble has to be to show all of its page.
        pub needed: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Side {
        const NAME: &'static str = "MeronSide";
        type Type = super::Side;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Side {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Side {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().first_child() else {
                return (0, 0, -1, -1);
            };
            let for_size = match orientation {
                gtk::Orientation::Vertical if for_size >= 0 => self.child_width(&child, for_size),
                _ => for_size,
            };
            let (min, natural, _, _) = child.measure(orientation, for_size);
            (min, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let Some(child) = self.obj().first_child() else {
                return;
            };
            let own = self.child_width(&child, width);
            let mirrored = self.obj().direction() == gtk::TextDirection::Rtl;
            let left = if self.at_end.get() != mirrored {
                width - own
            } else {
                0
            };
            let shift =
                gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(left as f32, 0.0));
            child.allocate(own, height, baseline, Some(shift));
        }
    }

    impl Side {
        fn child_width(&self, child: &gtk::Widget, width: i32) -> i32 {
            let (min, natural, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
            most(width, self.needed.get()).min(natural).max(min)
        }
    }
}

/// The most of `width` a bubble gets, one that is cut off below `needed`.
fn most(width: i32, needed: i32) -> i32 {
    ((f64::from(width) * SHARE) as i32).max(needed.min(width))
}

glib::wrapper! {
    pub struct Side(ObjectSubclass<imp::Side>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Side {
    /// Its bubble holds a page laid out for `width`, so it may take more than
    /// its share, up to the whole conversation. Never less again: a page that
    /// has the room no longer tells how much it needs.
    pub fn make_room(&self, width: i32) {
        if width > self.imp().needed.get() {
            self.imp().needed.set(width);
            self.queue_resize();
        }
    }

    /// `row`, a bubble, on one's own side or the other's. It is gone while
    /// `row` is hidden.
    pub fn new(row: &gtk::Box, at_end: bool) -> Self {
        let this: Self = glib::Object::new();
        this.imp().at_end.set(at_end);
        row.set_halign(gtk::Align::Fill);
        row.set_parent(&this);
        row.bind_property("visible", &this, "visible")
            .sync_create()
            .build();
        this
    }
}

#[cfg(test)]
mod tests {
    use super::most;

    #[test]
    fn a_wide_page_takes_the_room_there_is() {
        assert_eq!(most(1000, 0), 700);
        assert_eq!(most(1000, 600), 700);
        assert_eq!(most(1000, 850), 850);
        assert_eq!(most(1000, 1400), 1000);
    }
}
