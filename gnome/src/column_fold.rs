//! A column of the board made as narrow as its icon and its name set
//! sideways, as in Meron, and wide again.

use super::i18n::{t, tf};
use super::sideways::Sideways;
use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;
use std::rc::Rc;

/// How wide a minimized column is.
pub const NARROW: i32 = 48;

/// The button in a column's head that minimizes it.
pub fn button() -> gtk::Button {
    gtk::Button::builder()
        .icon_name("list-remove-symbolic")
        .tooltip_text(t("kanban.actions.minimizeColumn"))
        .css_classes(["flat", "circular"])
        .valign(gtk::Align::Center)
        .build()
}

/// Have `minimize` in `head` minimize the column `widget`, and a click on it
/// widen it. `parts`, its name first, are hidden meanwhile, and `minimized` says which it is,
/// starting with `at_first`. What is returned turns it too. `fit` gives it its width, minimized or
/// not, and `turned` hears of each change the user makes.
#[allow(clippy::too_many_arguments)]
pub fn foldable(
    widget: &gtk::Box,
    head: &gtk::Box,
    minimize: &gtk::Button,
    title: &gtk::Label,
    parts: &[gtk::Widget],
    minimized: &Rc<Cell<bool>>,
    at_first: bool,
    fit: impl Fn(&gtk::Box, bool) + 'static,
    turned: impl Fn(bool) + 'static,
) -> Rc<dyn Fn(bool)> {
    // Its name in the narrow strip.
    let sideways = Sideways::of(title);
    sideways.set_halign(gtk::Align::Center);
    head.insert_child_after(&sideways, parts.first());

    // The column holds its widgets, so what they do holds them weakly: one
    // taken off the board would stay in memory.
    let parts: Vec<_> = parts.iter().map(|part| part.downgrade()).collect();
    let (column, state) = (widget.downgrade(), minimized.clone());
    let (shrunk, head) = (minimize.downgrade(), head.downgrade());
    let sideways = sideways.downgrade();
    let show = move |minimized: bool| {
        let Some(column) = column.upgrade() else {
            return;
        };
        let (Some(shrunk), Some(head)) = (shrunk.upgrade(), head.upgrade()) else {
            return;
        };
        state.set(minimized);
        for part in parts.iter().filter_map(|part| part.upgrade()) {
            part.set_visible(!minimized);
        }
        fit(&column, minimized);
        head.set_orientation(if minimized {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        // All of the strip is its head then, to click or to drag by.
        head.set_vexpand(minimized);
        shrunk.set_visible(!minimized);
        if let Some(sideways) = sideways.upgrade() {
            sideways.set_visible(minimized);
        }
        column.set_focusable(minimized);
        if minimized {
            column.add_css_class("minimized");
            column.set_cursor_from_name(Some("pointer"));
        } else {
            column.remove_css_class("minimized");
            column.set_cursor(None);
        }
    };
    show(at_first);
    let (column, button) = (widget.downgrade(), minimize.downgrade());
    let turn: Rc<dyn Fn(bool)> = Rc::new(move |minimized| {
        let Some(column) = column.upgrade() else {
            return;
        };
        show(minimized);
        turned(minimized);
        // What had the focus is hidden now.
        if minimized {
            column.grab_focus();
        } else if let Some(button) = button.upgrade() {
            button.grab_focus();
        }
    });
    let turning = turn.clone();
    minimize.connect_clicked(move |_| turning(true));
    // A click anywhere on the strip expands it, as in Meron, and so do the
    // keys that press a button. One that turns into a drag doesn't.
    let click = gtk::GestureClick::new();
    let (state, turning) = (minimized.clone(), turn.clone());
    click.connect_released(move |_, _, _, _| {
        if state.get() {
            turning(false);
        }
    });
    widget.add_controller(click);
    let keys = gtk::EventControllerKey::new();
    let (state, turning) = (minimized.clone(), turn.clone());
    keys.connect_key_pressed(move |_, key, _, _| {
        use gtk::gdk::Key;
        let presses = [Key::Return, Key::KP_Enter, Key::ISO_Enter, Key::space].contains(&key);
        if presses && state.get() {
            turning(false);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    widget.add_controller(keys);
    // Which column it is, as its name may be cut short: with whose it is, where
    // the title's own tooltip tells.
    widget.set_has_tooltip(true);
    let (state, title) = (minimized.clone(), title.downgrade());
    widget.connect_query_tooltip(move |_, _, _, _, tooltip| {
        let Some(title) = title.upgrade().filter(|_| state.get()) else {
            return false;
        };
        let name = title.tooltip_text().unwrap_or_else(|| title.label());
        tooltip.set_text(Some(&tf(
            "kanban.actions.expandColumnNamed",
            &[("label", &name)],
        )));
        true
    });
    turn
}
