//! What floats over a conversation, of mail or in a chat, which scrolls on
//! under it as in Meron: the controls at its top, over a veil fading into the
//! messages, and the box to answer in at its end, over the same veil mirrored.

use crate::readable::Readable;
use gtk::prelude::*;
use gtk::{gdk, glib};

/// How much of a conversation's top the controls cover: their 12px gap above
/// and their pill (see style.rs).
pub const TOOLBAR_COVER: i32 = 12 + 46;

/// Floats `left` and `right` over the top of `conversation`, each a pill.
pub fn toolbar(conversation: &gtk::Overlay, left: &gtk::Box, right: &gtk::Box) {
    let veil = gtk::Box::new(gtk::Orientation::Vertical, 0);
    veil.add_css_class("toolbar-veil");
    veil.set_valign(gtk::Align::Start);
    veil.set_can_target(false);
    conversation.add_overlay(&veil);
    left.set_halign(gtk::Align::Start);
    right.set_halign(gtk::Align::End);
    for pill in [left, right] {
        pill.add_css_class("toolbar-pill");
        pill.set_valign(gtk::Align::Start);
        conversation.add_overlay(pill);
    }
    // In a narrow pane, the right pill, with its search open, would run into
    // the left one: that is cut as short as it can be, and then steps aside
    // until there is room again. Checked as the pills are placed, which
    // changes nothing else.
    let (left, right) = (left.downgrade(), right.downgrade());
    conversation.connect_get_child_position(move |overlay, widget| {
        let (left, right) = (left.upgrade()?, right.upgrade()?);
        if widget != left.upcast_ref::<gtk::Widget>() {
            return None;
        }
        let (least, wanted, _, _) = left.measure(gtk::Orientation::Horizontal, -1);
        let room = overlay.width() - right.measure(gtk::Orientation::Horizontal, -1).1;
        let fits = least <= room;
        left.set_opacity(if fits { 1.0 } else { 0.0 });
        left.set_can_target(fits);
        left.set_can_focus(fits);
        let width = wanted.min(room).max(least);
        let height = left.measure(gtk::Orientation::Vertical, width).1;
        let x = match overlay.direction() {
            gtk::TextDirection::Rtl => overlay.width() - width,
            _ => 0,
        };
        Some(gdk::Rectangle::new(x, 0, width, height))
    });
}

/// Scrolls so that `widget`, which has the focus, is clear of the toolbar and
/// of what floats over the last `end` pixels: GTK only brings it into the
/// view, which goes on under both.
pub fn uncover(scroll: &gtk::ScrolledWindow, widget: &gtk::Widget, end: i32) {
    let Some(bounds) = widget.compute_bounds(scroll) else {
        return;
    };
    let above = f64::from(bounds.y()) - f64::from(TOOLBAR_COVER);
    let below = f64::from(bounds.y() + bounds.height()) - f64::from(scroll.height() - end);
    // Of one taller than the room there is, its top.
    let by = if above < 0.0 {
        above
    } else {
        below.clamp(0.0, above)
    };
    if by != 0.0 {
        let position = scroll.vadjustment();
        position.set_value(position.value() + by);
    }
}

/// Floats `footer` over the end of `conversation`, no wider than `maximum`.
/// `room`, the last thing `scroll` shows, is kept as tall, so that the last
/// message can scroll up clear of it. Returns the band it floats in.
pub fn footer(
    conversation: &gtk::Overlay,
    scroll: &gtk::ScrolledWindow,
    footer: &gtk::Box,
    room: &gtk::Box,
    maximum: i32,
) -> Readable {
    // Only the footer itself takes the pointer: the conversation showing
    // through around it can still be clicked, and scrolled.
    let band = Readable::new(footer, maximum);
    band.add_css_class("reply-band");
    band.pass_through();
    band.set_valign(gtk::Align::End);
    conversation.add_overlay(&band);
    // The wheel over it scrolls the conversation, unless what is written
    // there scrolls itself.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let scrolls = scroll.downgrade();
    wheel.connect_scroll(move |wheel, _, dy| {
        let Some(scroll) = scrolls.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let adjustment = scroll.vadjustment();
        // As far as GTK's own scrolling goes for a wheel's click.
        let step = match wheel.unit() {
            gdk::ScrollUnit::Wheel => adjustment.page_size().powf(2.0 / 3.0),
            _ => 1.0,
        };
        adjustment.set_value(adjustment.value() + dy * step);
        glib::Propagation::Stop
    });
    footer.add_controller(wheel);
    // As tall as it came out: a size group would only know its height for one
    // line of what wraps, and the least a text being written needs.
    let (floats, over, room) = (band.downgrade(), conversation.downgrade(), room.downgrade());
    band.connect_placed(move || {
        let (floats, over, room) = (floats.clone(), over.clone(), room.clone());
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            if let (Some(floats), Some(over), Some(room)) =
                (floats.upgrade(), over.upgrade(), room.upgrade())
                && let Some(bounds) = floats.compute_bounds(&over)
            {
                let height = bounds.height().ceil() as i32;
                if room.height_request() != height {
                    room.set_height_request(height);
                }
            }
            glib::ControlFlow::Break
        });
    });
    band
}
