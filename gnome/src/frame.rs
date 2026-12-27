//! The window's frame, as in Meron: one title bar across its whole width and
//! the strip of icons down its left side, in one color. What is open lies on
//! them as a surface of its own.

use super::SEARCH_WIDTH;
use adw::prelude::*;
use gtk::{gdk, gio};

/// The size of the strip's tiles, and of the pictures that fill them.
pub const TILE: i32 = 40;

/// The title bar: Meron's icon, the search of the view that is open, the
/// app's own buttons, and the window's.
pub struct TitleBar {
    pub root: adw::HeaderBar,
    /// The way back to the list in a narrow window, by view.
    backs: gtk::Stack,
    searches: gtk::Stack,
}

impl TitleBar {
    /// `views` has each view's name, search field and button back, if any.
    pub fn new(views: &[(&str, &gtk::Widget, Option<&gtk::Button>)], tools: &gtk::Box) -> TitleBar {
        let logo = gtk::Image::from_icon_name(super::ICON_NAME);
        logo.set_pixel_size(20);
        logo.add_css_class("title-logo");
        // It gives way to the window's buttons where they are on the left.
        let controls = gtk::WindowControls::new(gtk::PackType::Start);
        controls
            .bind_property("empty", &logo, "visible")
            .sync_create()
            .build();
        let backs = gtk::Stack::builder().hhomogeneous(false).build();
        let searches = gtk::Stack::new();
        for (name, search, back) in views {
            searches.add_named(*search, Some(name));
            let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            if let Some(back) = back {
                back.add_css_class("flat");
                back.set_valign(gtk::Align::Center);
                slot.append(*back);
            }
            backs.add_named(&slot, Some(name));
        }
        let width = adw::Clamp::builder()
            .maximum_size(SEARCH_WIDTH)
            .tightening_threshold(400)
            .valign(gtk::Align::Center)
            .child(&searches)
            .build();
        let root = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .title_widget(&width)
            .css_classes(["title-bar"])
            .build();
        root.pack_start(&controls);
        root.pack_start(&logo);
        root.pack_start(&backs);
        root.pack_end(tools);
        TitleBar {
            root,
            backs,
            searches,
        }
    }

    /// Follow the view shown. The calendar has no search of its own: mail's
    /// stays there, as in Meron.
    pub fn follow(&self, view: &str) {
        let search = if view == "calendar" { "mail" } else { view };
        self.searches.set_visible_child_name(search);
        self.backs.set_visible(view != "calendar");
        self.backs.set_visible_child_name(search);
    }
}

/// An icon or picture as the strip shows it: on a round tile, which gets
/// squarer as it is pointed at or open.
pub fn tile(icon: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    icon.set_hexpand(true);
    let slot = gtk::Box::builder()
        .css_classes(["rail-tile"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    slot.set_size_request(TILE, TILE);
    slot.append(icon);
    gtk::Overlay::builder()
        .child(&slot)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build()
}

/// A count for the corner of a tile.
pub fn badge() -> gtk::Label {
    gtk::Label::builder()
        .css_classes(["rail-badge"])
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .can_target(false)
        .build()
}

/// A tile as wide as the strip, with the bar at the window's edge that marks
/// the open one.
pub fn rail_item(tile: &gtk::Overlay) -> gtk::Overlay {
    let bar = gtk::Box::builder()
        .css_classes(["rail-bar"])
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Center)
        .can_target(false)
        .build();
    let item = gtk::Overlay::builder().child(tile).build();
    item.add_overlay(&bar);
    item
}

/// The short line between the strip's groups.
pub fn rail_divider() -> gtk::Separator {
    gtk::Separator::builder()
        .orientation(gtk::Orientation::Horizontal)
        .halign(gtk::Align::Center)
        .css_classes(["rail-divider"])
        .build()
}

/// Have `rail` part its rows where their group, which is their name, changes.
pub fn divide_groups(rail: &gtk::ListBox) {
    rail.set_header_func(|row, before| {
        let parted = before.is_some_and(|before| before.widget_name() != row.widget_name());
        if !parted {
            row.set_header(None::<&gtk::Widget>);
        } else if row.header().is_none() {
            row.set_header(Some(&rail_divider()));
        }
    });
}

/// A right click on a blank spot of `part`, the title bar or the strip, opens
/// the main `menu` there, as in Meron. It is put over `over`, which holds them
/// or lies below.
pub fn offer_menu(part: &impl IsA<gtk::Widget>, over: &gtk::Box, menu: &gio::Menu) {
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        // Before the title bar offers the window manager's own menu.
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    let (over, menu) = (over.downgrade(), menu.clone());
    click.connect_pressed(move |click, _, x, y| {
        let (Some(part), Some(over)) = (click.widget(), over.upgrade()) else {
            return;
        };
        // What can be used there has menus of its own, or none.
        let mut hit = part.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(widget) = hit.filter(|widget| *widget != part) {
            if widget.is::<gtk::Button>()
                || widget.is::<gtk::MenuButton>()
                || widget.is::<gtk::Editable>()
                || widget.is::<gtk::ListBoxRow>()
            {
                return;
            }
            hit = widget.parent();
        }
        let at = gtk::graphene::Point::new(x as f32, y as f32);
        let Some(at) = part.compute_point(&over, &at) else {
            return;
        };
        click.set_state(gtk::EventSequenceState::Claimed);
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        let spot = gdk::Rectangle::new(at.x() as i32, at.y() as i32, 1, 1);
        super::triage::show_over(&over, &spot, popover.upcast_ref());
        popover.popup();
    });
    part.add_controller(click);
}
