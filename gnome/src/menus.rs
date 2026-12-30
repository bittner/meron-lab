//! The menus of a right click, as in Meron: what can be done, in groups, each
//! with its icon. What holds more opens beside the menu, as the pointer rests on
//! it, it is clicked, or the arrow key goes into it.

use super::label;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;

/// What a menu shows under one of its items.
type Under = Rc<dyn Fn(&gtk::Popover) -> gtk::Widget>;

#[derive(Clone)]
enum Act {
    Run(Rc<dyn Fn()>),
    Open(Under),
    /// Turned on or off, with the menu left open. Hears which.
    Turn(Rc<dyn Fn(bool)>),
    /// A line of its own, with what is in it.
    Show(gtk::Widget),
}

/// Something a menu offers.
#[derive(Clone)]
pub struct Item {
    icon: &'static str,
    text: String,
    act: Act,
    danger: bool,
    enabled: bool,
    /// Whether it is on, for one that can be.
    on: Option<bool>,
    /// The keys that do the same; empty for none.
    keys: String,
}

pub type Groups = Vec<Vec<Item>>;

impl Item {
    fn of(icon: &'static str, text: &str, act: Act) -> Item {
        Item {
            icon,
            text: text.to_string(),
            act,
            danger: false,
            enabled: true,
            on: None,
            keys: String::new(),
        }
    }

    pub fn new(icon: &'static str, text: &str, run: impl Fn() + 'static) -> Item {
        Item::of(icon, text, Act::Run(Rc::new(run)))
    }

    /// One that shows more beside it. What that offers closes the whole menu,
    /// which it is given.
    pub fn more(
        icon: &'static str,
        text: &str,
        under: impl Fn(&gtk::Popover) -> gtk::Widget + 'static,
    ) -> Item {
        Item::of(icon, text, Act::Open(Rc::new(under)))
    }

    /// One that is turned on and off, several of them at a time.
    pub fn turn(icon: &'static str, text: &str, on: bool, run: impl Fn(bool) + 'static) -> Item {
        Item {
            on: Some(on),
            ..Item::of(icon, text, Act::Turn(Rc::new(run)))
        }
    }

    /// A line of controls among the items. It may have been in a menu before.
    pub fn show(line: &impl IsA<gtk::Widget>) -> Item {
        Item::of("", "", Act::Show(line.clone().upcast()))
    }

    /// One that does `action` of `window`, its name with `win.`, given
    /// `target`: told with its keys, turned off with it, and marked where it
    /// is what the action is set to.
    pub fn act(
        window: &gtk::ApplicationWindow,
        icon: &'static str,
        text: &str,
        action: &str,
        target: Option<glib::Variant>,
    ) -> Item {
        let keys = window
            .application()
            .and_then(|app| app.accels_for_action(action).first().cloned())
            .and_then(gtk::accelerator_parse)
            .map(|(key, held)| gtk::accelerator_get_label(key, held).to_string());
        let known = window.lookup_action(action.trim_start_matches("win."));
        let enabled = known.as_ref().is_none_or(|known| known.is_enabled());
        let state = known.and_then(|known| known.state());
        let (on, action, wanted) = (window.downgrade(), action.to_string(), target.clone());
        let run = move || {
            if let Some(window) = on.upgrade() {
                let _ = WidgetExt::activate_action(&window, &action, target.as_ref());
            }
        };
        let is_on = state.and_then(|state| match &wanted {
            Some(wanted) => Some(state == *wanted),
            None => state.get::<bool>(),
        });
        Item {
            on: is_on,
            keys: keys.unwrap_or_default(),
            ..Item::new(icon, text, run)
        }
        .enabled(enabled)
    }

    /// Marked as the one that holds, or not.
    pub fn on(self, on: bool) -> Item {
        Item {
            on: Some(on),
            ..self
        }
    }

    /// One that takes something away.
    pub fn danger(self) -> Item {
        Item {
            danger: true,
            ..self
        }
    }

    pub fn enabled(self, enabled: bool) -> Item {
        Item { enabled, ..self }
    }

    /// What stands for it in `menu`.
    fn line(&self, menu: &gtk::Popover) -> gtk::Widget {
        match &self.act {
            Act::Show(line) => {
                if let Some(before) = line.parent().and_downcast::<gtk::Box>() {
                    before.remove(line);
                }
                line.clone()
            }
            _ => self.button(menu).upcast(),
        }
    }

    fn button(&self, menu: &gtk::Popover) -> gtk::Button {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        if !self.icon.is_empty() {
            line.append(&gtk::Image::from_icon_name(self.icon));
        }
        let text = label(&self.text, &[]);
        text.set_hexpand(true);
        text.set_max_width_chars(40);
        line.append(&text);
        if !self.keys.is_empty() {
            line.append(&label(&self.keys, &["dim-label", "caption"]));
        }
        let button = gtk::Button::builder()
            .child(&line)
            .css_classes(["flat"])
            .sensitive(self.enabled)
            .build();
        if self.danger {
            button.add_css_class("danger");
        }
        let mark = gtk::Image::from_icon_name("object-select-symbolic");
        let show = {
            let mark = mark.clone();
            move |button: &gtk::Button, on: bool| {
                // Its room stays, so the menu keeps its width.
                mark.set_opacity(if on { 1.0 } else { 0.0 });
                button.update_state(&[gtk::accessible::State::Pressed(if on {
                    gtk::AccessibleTristate::True
                } else {
                    gtk::AccessibleTristate::False
                })]);
            }
        };
        if let Some(on) = self.on {
            line.append(&mark);
            show(&button, on);
        }
        let menu = menu.downgrade();
        match self.act.clone() {
            Act::Run(run) => {
                button.connect_clicked(move |_| {
                    if let Some(menu) = menu.upgrade() {
                        menu.popdown();
                    }
                    run();
                });
            }
            Act::Turn(run) => {
                let now = Cell::new(self.on == Some(true));
                button.connect_clicked(move |button| {
                    now.set(!now.get());
                    show(button, now.get());
                    run(now.get());
                });
            }
            Act::Show(_) => {}
            Act::Open(under) => {
                line.append(&gtk::Image::from_icon_name("go-next-symbolic"));
                opens_beside(&button, &menu, under);
                return button;
            }
        }
        rests_on(&button, close_beside);
        button
    }
}

/// How long the pointer rests on an item before what is beside the menu
/// changes: on its way there it may cross others.
const REST: std::time::Duration = std::time::Duration::from_millis(150);

/// Have `then` run once the pointer rests on `button`.
fn rests_on(button: &gtk::Button, then: impl Fn(&gtk::Button) + 'static) {
    let then = Rc::new(then);
    // Counts the times it came and went: only a wait none cut short is over.
    let turn = Rc::new(Cell::new(0u32));
    // Where it was last, whether it is there since, and whether what follows
    // was done for that place: what opens or closes under a pointer that keeps
    // still has it leave and come again.
    let last = Rc::new(Cell::new((f64::NAN, f64::NAN)));
    let inside = Rc::new(Cell::new(false));
    let done = Rc::new(Cell::new(false));
    let motion = gtk::EventControllerMotion::new();
    let (came, on) = (turn.clone(), button.downgrade());
    let (is_in, was_done) = (inside.clone(), done.clone());
    let comes = move |_: &gtk::EventControllerMotion, x: f64, y: f64| {
        let still = last.replace((x, y)) == (x, y);
        if is_in.get() || (still && was_done.get()) {
            return;
        }
        is_in.set(true);
        was_done.set(false);
        let now = came.get().wrapping_add(1);
        came.set(now);
        let (came, on, then) = (came.clone(), on.clone(), then.clone());
        let done = was_done.clone();
        glib::timeout_add_local_once(REST, move || {
            if let Some(button) = on.upgrade()
                && came.get() == now
                && button.is_mapped()
            {
                done.set(true);
                then(&button);
            }
        });
    };
    motion.connect_enter(comes.clone());
    motion.connect_motion(comes);
    motion.connect_leave(move |motion| {
        inside.set(false);
        // A click or a key may have opened it before the wait was over.
        if motion
            .widget()
            .is_some_and(|button| button.has_css_class("opened"))
        {
            done.set(true);
        }
        turn.set(turn.get().wrapping_add(1));
    });
    button.add_controller(motion);
}

/// What is open beside the menu `button` is in.
fn beside(button: &gtk::Button) -> Option<gtk::Popover> {
    let mut child = button.parent()?.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(side) = widget.downcast::<gtk::Popover>()
            && side.is_visible()
        {
            return Some(side);
        }
    }
    None
}

fn close_beside(button: &gtk::Button) {
    if let Some(side) = beside(button) {
        side.popdown();
    }
}

/// The keys that go into what is beside an item, and back out.
fn arrows(widget: &impl IsA<gtk::Widget>) -> (gdk::Key, gdk::Key) {
    if widget.direction() == gtk::TextDirection::Rtl {
        (gdk::Key::Left, gdk::Key::Right)
    } else {
        (gdk::Key::Right, gdk::Key::Left)
    }
}

/// Have `button` open what is `under` it beside `menu`.
fn opens_beside(button: &gtk::Button, menu: &glib::WeakRef<gtk::Popover>, under: Under) {
    let open = {
        let menu = menu.clone();
        Rc::new(move |button: &gtk::Button, focus: bool| {
            let shown = beside(button).filter(|_| button.has_css_class("opened"));
            let side = match (shown, menu.upgrade()) {
                (Some(side), _) => side,
                (None, Some(menu)) => {
                    close_beside(button);
                    match open(&menu, button, &under(&menu)) {
                        Some(side) => side,
                        None => return,
                    }
                }
                (None, None) => return,
            };
            // The keyboard goes on in it, once what it holds is read, unless
            // it went elsewhere meanwhile.
            if focus && !side.child_focus(gtk::DirectionType::TabForward) {
                let (side, button) = (side.downgrade(), button.downgrade());
                glib::timeout_add_local(std::time::Duration::from_millis(30), move || {
                    match (side.upgrade(), button.upgrade()) {
                        (Some(side), Some(button))
                            if side.is_visible()
                                && button.has_focus()
                                && !side.child_focus(gtk::DirectionType::TabForward) =>
                        {
                            glib::ControlFlow::Continue
                        }
                        _ => glib::ControlFlow::Break,
                    }
                });
            }
        })
    };
    let hovered = open.clone();
    rests_on(button, move |button| hovered(button, false));
    let clicked = open.clone();
    button.connect_clicked(move |button| clicked(button, true));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |keys, key, _, _| {
        match keys.widget().and_downcast::<gtk::Button>() {
            Some(button) if key == arrows(&button).0 => {
                open(&button, true);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    button.add_controller(keys);
}

/// Show `content` beside `menu`, next to `from`, until either is closed.
fn open(menu: &gtk::Popover, from: &gtk::Button, content: &gtk::Widget) -> Option<gtk::Popover> {
    // In what the item is in: within the button, its clicks would be the
    // button's too.
    let list = from.parent()?;
    let bounds = from.compute_bounds(&list)?;
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(content);
    let rtl = from.direction() == gtk::TextDirection::Rtl;
    let side = gtk::Popover::builder()
        .child(&page)
        .has_arrow(false)
        // Without a grab of its own over the menu's, the desktop ends the app
        // as it closes the menu for another one.
        .autohide(true)
        .position(if rtl {
            gtk::PositionType::Left
        } else {
            gtk::PositionType::Right
        })
        .valign(gtk::Align::Start)
        .css_classes(["menu-list"])
        .build();
    side.set_parent(&list);
    side.set_pointing_to(Some(&gdk::Rectangle::new(
        bounds.x() as i32,
        bounds.y() as i32,
        bounds.width() as i32,
        bounds.height() as i32,
    )));
    // Its first item level with this one.
    side.set_offset(if rtl { -4 } else { 4 }, -7);
    from.add_css_class("opened");

    let keys = gtk::EventControllerKey::new();
    let (closing, back) = (side.downgrade(), from.downgrade());
    keys.connect_key_pressed(move |_, key, _, _| {
        let (Some(side), Some(from)) = (closing.upgrade(), back.upgrade()) else {
            return glib::Propagation::Proceed;
        };
        if key != gdk::Key::Escape && key != arrows(&from).1 {
            return glib::Propagation::Proceed;
        }
        from.grab_focus();
        side.popdown();
        glib::Propagation::Stop
    });
    page.add_controller(keys);

    let with_menu = side.downgrade();
    let following = Cell::new(Some(menu.connect_closed(move |_| {
        if let Some(side) = with_menu.upgrade() {
            side.popdown();
        }
    })));
    let (menu, from) = (menu.downgrade(), from.downgrade());
    side.connect_closed(move |side| {
        if let (Some(menu), Some(id)) = (menu.upgrade(), following.take()) {
            menu.disconnect(id);
            // GTK keeps the click that closes this to itself, where it is to
            // do what it says on the item it is on.
            let on = menu.upcast_ref::<gtk::Native>();
            let item = super::triage::held_at(on, gdk::ModifierType::BUTTON1_MASK)
                .and_then(|(x, y)| menu.pick(x, y, gtk::PickFlags::DEFAULT))
                .and_then(|at| {
                    at.clone()
                        .downcast::<gtk::Button>()
                        .ok()
                        .or_else(|| at.ancestor(gtk::Button::static_type()).and_downcast())
                });
            if let Some(item) = item {
                glib::idle_add_local_once(move || {
                    item.grab_focus();
                    item.emit_clicked();
                });
            }
        }
        if let Some(from) = from.upgrade() {
            from.remove_css_class("opened");
        }
        let side = side.clone();
        // What was picked in it still has to run.
        glib::idle_add_local_once(move || side.unparent());
    });
    let focus = list.root().and_then(|root| root.focus());
    side.popup();
    // It takes the keyboard, which only a click or a key gives it.
    if let Some(focus) = focus {
        focus.grab_focus();
    }
    Some(side)
}

/// What stands for `picker` in a menu: its choices unfold under it, drawn by
/// `lines`, where a popover of its own would close the menu as it is clicked.
/// `shown` draws the one chosen.
pub fn unfolds(
    picker: &gtk::DropDown,
    lines: &gtk::SignalListItemFactory,
    shown: impl Fn(u32) -> gtk::Widget + 'static,
) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let chosen = adw::Bin::builder().hexpand(true).build();
    chosen.set_child(Some(&shown(picker.selected())));
    line.append(&chosen);
    line.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
    let button = gtk::ToggleButton::builder()
        .child(&line)
        .css_classes(["flat"])
        .build();
    button.set_tooltip_text(picker.tooltip_text().as_deref());
    let list = gtk::ListView::builder()
        .model(&gtk::NoSelection::new(picker.model()))
        .factory(lines)
        .single_click_activate(true)
        .css_classes(["menu-choices"])
        .build();
    let choices = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(200)
        .child(&list)
        .build();
    button
        .bind_property("active", &choices, "visible")
        .sync_create()
        .build();
    let (picking, folding) = (picker.downgrade(), button.downgrade());
    list.connect_activate(move |_, at| {
        if let (Some(picker), Some(button)) = (picking.upgrade(), folding.upgrade()) {
            // Before its row goes, with the keyboard on it.
            button.grab_focus();
            button.set_active(false);
            picker.set_selected(at);
        }
    });
    let chosen = chosen.downgrade();
    picker.connect_selected_notify(move |picker| {
        if let Some(chosen) = chosen.upgrade() {
            chosen.set_child(Some(&shown(picker.selected())));
        }
    });
    let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
    all.append(&button);
    all.append(&choices);
    all
}

/// Put `groups` in `list`, in place of what was there, a line between them.
pub fn fill(list: &gtk::Box, menu: &gtk::Popover, groups: &Groups) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for group in groups.iter().filter(|group| !group.is_empty()) {
        if list.first_child().is_some() {
            list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        for item in group {
            list.append(&item.line(menu));
        }
    }
}

/// The items of `groups`, for what a menu shows under one of its own.
pub fn list(menu: &gtk::Popover, groups: &Groups) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fill(&list, menu, groups);
    list
}

/// A menu of `groups`, to be shown somewhere.
pub fn popover(groups: &Groups) -> gtk::Popover {
    let menu = gtk::Popover::builder()
        .has_arrow(false)
        .css_classes(["menu-list"])
        .build();
    // There may be more than the screen has room for.
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .child(&list(&menu, groups))
        .build();
    menu.set_child(Some(&scroll));
    menu
}

/// Have `button` open a menu of what `groups` has for its window then.
pub fn made_as_it_opens(
    button: &gtk::MenuButton,
    groups: impl Fn(&gtk::ApplicationWindow) -> Groups + 'static,
) {
    button.set_create_popup_func(move |button| {
        let window = button.root().and_downcast::<gtk::ApplicationWindow>();
        if let Some(window) = window {
            let menu = popover(&groups(&window));
            menu.set_has_arrow(true);
            button.set_popover(Some(&menu));
        }
    });
}

/// Put `above` at the top of a menu's items.
pub fn put_above(menu: &gtk::Popover, above: &impl IsA<gtk::Widget>) {
    let view = menu.child().and_then(|scroll| scroll.first_child());
    let items = view.and_then(|view| view.first_child());
    if let Some(items) = items.and_downcast::<gtk::Box>() {
        items.prepend(above);
    }
}

/// The menu at a place in `over`, as a right click asks for.
pub fn show_at(menu: &gtk::Popover, over: &gtk::Box, spot: &gdk::Rectangle) {
    menu.set_halign(gtk::Align::Start);
    super::triage::show_over(over, spot, menu);
    menu.popup();
}

/// The same at a place in `widget`, whichever window it is in.
pub fn show_in(menu: &gtk::Popover, widget: &gtk::Widget, (x, y): (f64, f64)) {
    // Over all of the window's content: a popover takes after what it is in,
    // and goes with it.
    let mut over = None;
    let mut at = Some(widget.clone());
    while let Some(widget) = at {
        at = widget.parent();
        over = widget.downcast::<gtk::Box>().ok().or(over);
    }
    let Some(over) = over else { return };
    let point = gtk::graphene::Point::new(x as f32, y as f32);
    let point = widget.compute_point(&over, &point).unwrap_or(point);
    let spot = gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
    show_at(menu, &over, &spot);
}
