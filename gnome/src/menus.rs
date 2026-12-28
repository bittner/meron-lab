//! The menus of a right click, as in Meron: what can be done, in groups, each
//! with its icon. What holds more slides in, as in GNOME's own menus, so one
//! popover shows it all.

use super::label;
use adw::prelude::*;
use gtk::glib;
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

    /// One that shows more in its place.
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
                let title = self.text.clone();
                button.connect_clicked(move |button| {
                    if let Some(menu) = menu.upgrade() {
                        open(&menu, button, &title, &under(&menu));
                    }
                });
            }
        }
        button
    }
}

/// Slide `content` in, in place of the items `from` is among.
fn open(menu: &gtk::Popover, from: &gtk::Button, title: &str, content: &gtk::Widget) {
    let Some(pages) = menu.child().and_downcast::<gtk::Stack>() else {
        return;
    };
    let Some(before) = pages.visible_child() else {
        return;
    };
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    line.append(&gtk::Image::from_icon_name("go-previous-symbolic"));
    line.append(&label(title, &["heading"]));
    let back = gtk::Button::builder()
        .child(&line)
        .css_classes(["flat"])
        .build();
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(&back);
    page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    page.append(content);
    pages.add_child(&page);
    pages.set_visible_child(&page);
    let (pages, shown, from) = (pages.downgrade(), page.downgrade(), from.downgrade());
    back.connect_clicked(move |_| {
        let (Some(pages), Some(page)) = (pages.upgrade(), shown.upgrade()) else {
            return;
        };
        pages.set_visible_child(&before);
        if let Some(from) = from.upgrade() {
            from.grab_focus();
        }
        // Once it has slid away.
        let wait = std::time::Duration::from_millis(u64::from(pages.transition_duration()) + 50);
        glib::timeout_add_local_once(wait, move || {
            if page.parent().is_some() {
                pages.remove(&page);
            }
        });
    });
    // The keyboard goes on in it.
    if !content.child_focus(gtk::DirectionType::TabForward) {
        back.grab_focus();
    }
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
    let pages = gtk::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .interpolate_size(true)
        .transition_type(gtk::StackTransitionType::SlideLeftRight)
        .build();
    let menu = gtk::Popover::builder()
        .child(&pages)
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
    pages.add_child(&scroll);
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
    let pages = menu.child().and_downcast::<gtk::Stack>();
    let scroll = pages.and_then(|pages| pages.visible_child());
    let view = scroll.and_then(|scroll| scroll.first_child());
    let items = view.and_then(|view| view.first_child());
    if let Some(items) = items.and_downcast::<gtk::Box>() {
        items.prepend(above);
    }
}

/// The menu at a place in `over`, as a right click asks for.
pub fn show_at(menu: &gtk::Popover, over: &gtk::Box, spot: &gtk::gdk::Rectangle) {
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
    let spot = gtk::gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
    show_at(menu, &over, &spot);
}
