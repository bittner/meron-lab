//! A line of text turned to read from top to bottom, for a place too narrow
//! for it: GTK's own label only runs across.

use adw::prelude::*;
use gtk::{glib, graphene, gsk, subclass::prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Sideways {
        pub label: gtk::Label,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sideways {
        const NAME: &'static str = "MeronSideways";
        type Type = super::Sideways;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Sideways {
        fn constructed(&self) {
            self.parent_constructed();
            self.label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            self.label.set_parent(&*self.obj());
        }

        fn dispose(&self) {
            self.label.unparent();
        }
    }

    impl WidgetImpl for Sideways {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // As long as the text is wide, and as wide as it is high.
            let (least, natural, _, _) = self.label.measure(
                match orientation {
                    gtk::Orientation::Vertical => gtk::Orientation::Horizontal,
                    _ => gtk::Orientation::Vertical,
                },
                -1,
            );
            (least, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let turned = gsk::Transform::new()
                .translate(&graphene::Point::new(width as f32, 0.0))
                .rotate(90.0);
            self.label.allocate(height, width, -1, Some(turned));
        }
    }
}

glib::wrapper! {
    pub struct Sideways(ObjectSubclass<imp::Sideways>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Sideways {
    /// What `label` says, kept up with it.
    pub fn of(label: &gtk::Label) -> Sideways {
        let this: Sideways = glib::Object::new();
        this.set_css_classes(&["heading", "column-name"]);
        label
            .bind_property("label", &this.imp().label, "label")
            .sync_create()
            .build();
        this
    }
}
