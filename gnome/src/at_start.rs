//! Holds a widget at its start, as wide as it wants to be where there is
//! room, and asking for no more than the least: a long name in it doesn't
//! make what it is in wider.

use adw::prelude::*;
use gtk::{glib, subclass::prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct AtStart;

    #[glib::object_subclass]
    impl ObjectSubclass for AtStart {
        const NAME: &'static str = "MeronAtStart";
        type Type = super::AtStart;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for AtStart {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for AtStart {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().first_child() else {
                return (0, 0, -1, -1);
            };
            let (least, natural, _, _) = child.measure(orientation, -1);
            match orientation {
                gtk::Orientation::Horizontal => (least, least, -1, -1),
                _ => (least, natural, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let Some(child) = self.obj().first_child() else {
                return;
            };
            let (least, natural, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
            let wide = natural.min(width).max(least);
            let x = match self.obj().direction() {
                gtk::TextDirection::Rtl => width - wide,
                _ => 0,
            };
            child.size_allocate(&gtk::Allocation::new(x, 0, wide, height), -1);
        }
    }
}

glib::wrapper! {
    pub struct AtStart(ObjectSubclass<imp::AtStart>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl AtStart {
    pub fn of(child: &impl IsA<gtk::Widget>) -> AtStart {
        let this: AtStart = glib::Object::new();
        child.set_parent(&this);
        this.set_hexpand(true);
        this
    }
}
