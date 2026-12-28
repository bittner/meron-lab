//! A field of recipients: each finished one a chip, and the one being typed
//! as text after them, as in Meron. What it holds is still one address list,
//! which is what drafts, sending and encryption take.

use crate::compose::{address_name, bare_address, is_bare_address, split_addresses};
use crate::i18n::tf;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The tallest the field gets before it scrolls, so a long list never pushes
/// the message off the window.
const MAX_HEIGHT: i32 = 102;

/// How wide the text after the chips asks to be, in characters: with less
/// left on the line it goes to the next.
const TEXT_WIDTH: std::ops::RangeInclusive<i32> = 5..=36;

/// The chips the keyboard has picked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Picked {
    #[default]
    Nothing,
    One(usize),
    All,
}

/// The recipients `text` finishes, by a separator behind each, and what is
/// left of it. A space finishes an address alone, not a name.
fn finished(text: &str) -> (Vec<String>, String) {
    // An address put behind it stands alone only if what is before it ended.
    const NEXT: &str = "x@x";
    let mut entries = split_addresses(&format!("{text}{NEXT}"));
    let last = entries.pop().unwrap_or_default();
    let left = last.strip_suffix(NEXT).unwrap_or(&last).to_string();
    (entries, left)
}

/// Whether `entry` is an address, or a name with one, that mail can go to.
fn is_complete(entry: &str) -> bool {
    is_bare_address(&bare_address(entry))
}

/// The recipients a list opens with, and what of it is still being typed.
fn opened(list: &str) -> (Vec<String>, String) {
    let (mut entries, left) = finished(list);
    if is_complete(&left) {
        entries.push(left.trim().to_string());
        return (entries, String::new());
    }
    (entries, left)
}

/// The list they make together.
fn joined(entries: &[String], typed: &str) -> String {
    let typed = Some(typed.trim()).filter(|typed| !typed.is_empty());
    let all: Vec<&str> = entries.iter().map(String::as_str).chain(typed).collect();
    all.join(", ")
}

pub struct Chips {
    /// Where the next recipient is typed.
    pub entry: gtk::Entry,
    view: gtk::ScrolledWindow,
    wrap: adw::WrapBox,
    entries: RefCell<Vec<String>>,
    shown: RefCell<Vec<gtk::Widget>>,
    picked: Cell<Picked>,
    /// How long the typed text was, to tell typing from deleting.
    length: Cell<usize>,
    /// Set while the field changes its own text.
    quiet: Cell<bool>,
    /// An input method is putting together a character: the keys are its own.
    composing: Cell<bool>,
    /// The list as last told of.
    told: RefCell<String>,
    changed: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl Chips {
    /// The field holding `list`. Whoever made it keeps it: its widgets don't.
    pub fn new(list: &str) -> Rc<Chips> {
        let entry = gtk::Entry::builder()
            .has_frame(false)
            .hexpand(true)
            .width_chars(*TEXT_WIDTH.start())
            .max_width_chars(*TEXT_WIDTH.start())
            .build();
        let wrap = adw::WrapBox::builder()
            .child_spacing(4)
            .line_spacing(4)
            .valign(gtk::Align::Center)
            .css_classes(["recipient-chips"])
            .build();
        wrap.append(&entry);
        let view = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            // Scrolls all the same; a bar would make a single line taller.
            .vscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_height(true)
            .max_content_height(MAX_HEIGHT)
            .hexpand(true)
            .child(&wrap)
            .build();
        let (entries, left) = opened(list);
        entry.set_text(&left);
        let this = Rc::new(Chips {
            entry,
            view,
            wrap,
            length: Cell::new(left.chars().count()),
            told: RefCell::new(joined(&entries, &left)),
            entries: RefCell::new(entries),
            shown: RefCell::default(),
            picked: Cell::default(),
            quiet: Cell::new(false),
            composing: Cell::new(false),
            changed: RefCell::default(),
        });
        this.redraw();
        this.listen();
        this
    }

    pub fn widget(&self) -> &gtk::ScrolledWindow {
        &self.view
    }

    /// Everyone in the field, the one still being typed included.
    pub fn text(&self) -> String {
        joined(&self.entries.borrow(), &self.entry.text())
    }

    /// Run `then` as the list changes. It mustn't hold the field strongly.
    pub fn connect_changed(&self, then: impl Fn() + 'static) {
        self.changed.borrow_mut().push(Rc::new(then));
    }

    fn listen(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.entry.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.typed();
            }
        });
        if let Some(text) = self.entry.delegate().and_downcast::<gtk::Text>() {
            let weak = Rc::downgrade(self);
            text.connect_preedit_changed(move |_, preedit| {
                if let Some(this) = weak.upgrade() {
                    this.composing.set(!preedit.is_empty());
                }
            });
        }
        // Ahead of the text's own keys. Those of the suggestions, added to the
        // entry later, come before these.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(this) => this.key(key, state),
            None => glib::Propagation::Proceed,
        });
        self.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            let Some(this) = weak.upgrade() else { return };
            this.pick(Picked::Nothing);
            // Half an address stays text, to go on with.
            if is_complete(&this.entry.text()) {
                this.finish();
            }
        });
        self.entry.add_controller(focus);
        // A press beside the chips types at the end, as in one long field.
        let press = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        press.connect_pressed(move |_, _, x, y| {
            let Some(this) = weak.upgrade() else { return };
            let on = this.wrap.pick(x, y, gtk::PickFlags::DEFAULT);
            if on.as_ref() == Some(this.wrap.upcast_ref()) {
                this.entry.grab_focus_without_selecting();
            }
        });
        self.wrap.add_controller(press);
        // The text stays in sight as chips push it down.
        let weak = Rc::downgrade(self);
        self.view.vadjustment().connect_changed(move |to| {
            let typing = weak.upgrade().is_some_and(|this| this.has_focus());
            if typing {
                to.set_value(to.upper() - to.page_size());
            }
        });
    }

    fn has_focus(&self) -> bool {
        self.entry
            .delegate()
            .is_some_and(|text| text.has_focus() || text.is_focus())
    }

    /// Tell of the list, if it is another than last told of.
    fn tell(&self) {
        let text = self.text();
        if self.told.replace(text.clone()) == text {
            return;
        }
        let changed = self.changed.borrow().clone();
        changed.iter().for_each(|then| then());
    }

    /// Ask for room for `length` characters of text.
    fn fit(&self, length: usize) {
        let width = (length as i32 + 2).clamp(*TEXT_WIDTH.start(), *TEXT_WIDTH.end());
        self.entry.set_max_width_chars(width);
    }

    /// The text changed under the keyboard, or by a suggestion taken.
    fn typed(self: &Rc<Self>) {
        if self.quiet.get() {
            return;
        }
        self.pick(Picked::Nothing);
        let text = self.entry.text();
        let length = text.chars().count();
        let grew = length > self.length.replace(length);
        self.fit(length);
        // Deleting, or typing in the middle, is left alone: a separator can
        // be taken out again, or an address mended.
        let at_end = self.entry.position() as usize == length || text.ends_with(", ");
        if grew && at_end {
            let (done, left) = finished(&text);
            if !done.is_empty() {
                let mut entries = self.entries.borrow().clone();
                entries.extend(done);
                return self.set(entries, &left);
            }
            if left.is_empty() {
                // Separators alone.
                let entries = self.entries.borrow().clone();
                return self.set(entries, "");
            }
        }
        self.tell();
    }

    /// Make the chips `entries`, with `typed` being typed after them.
    fn set(self: &Rc<Self>, entries: Vec<String>, typed: &str) {
        self.entries.replace(entries);
        self.picked.set(Picked::Nothing);
        if self.entry.text() != typed {
            self.quiet.set(true);
            self.entry.set_text(typed);
            self.quiet.set(false);
            self.entry.set_position(-1);
        }
        self.length.set(typed.chars().count());
        self.fit(typed.chars().count());
        self.redraw();
        self.tell();
    }

    /// What is typed becomes a chip.
    fn finish(self: &Rc<Self>) {
        let mut entries = self.entries.borrow().clone();
        entries.extend(split_addresses(&self.entry.text()));
        self.set(entries, "");
    }

    fn remove(self: &Rc<Self>, at: usize) {
        let mut entries = self.entries.borrow().clone();
        if at < entries.len() {
            entries.remove(at);
            let typed = self.entry.text();
            self.set(entries, &typed);
        }
    }

    /// Take a chip back into the text, to change it. What was being typed
    /// becomes a chip first, unless it is only half an address.
    fn edit(self: &Rc<Self>, at: usize) {
        self.entry.grab_focus_without_selecting();
        let typed = self.entry.text().trim().to_string();
        let mut entries = self.entries.borrow().clone();
        if at >= entries.len() || !(typed.is_empty() || is_complete(&typed)) {
            return;
        }
        let entry = entries.remove(at);
        if !typed.is_empty() {
            entries.push(typed);
        }
        self.set(entries, &entry);
    }

    fn pick(&self, picked: Picked) {
        self.picked.set(picked);
        for (at, chip) in self.shown.borrow().iter().enumerate() {
            if picked == Picked::All || picked == Picked::One(at) {
                chip.add_css_class("picked");
            } else {
                chip.remove_css_class("picked");
            }
        }
    }

    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        use gdk::ModifierType as Held;
        use glib::Propagation::{Proceed, Stop};
        let count = self.entries.borrow().len();
        // Held keys are pressed on their way to a shortcut.
        let holds = matches!(
            key,
            gdk::Key::Control_L | gdk::Key::Control_R | gdk::Key::Shift_L | gdk::Key::Shift_R
        );
        if self.composing.get() || count == 0 && self.entry.text().is_empty() || holds {
            return Proceed;
        }
        let held = state & (Held::CONTROL_MASK | Held::ALT_MASK | Held::SUPER_MASK);
        let with_control = held == Held::CONTROL_MASK;
        let letter = key.to_lower();
        let picked = self.picked.get();
        if with_control && picked != Picked::Nothing && matches!(letter, gdk::Key::c | gdk::Key::x)
        {
            let copied = match picked {
                Picked::One(at) => self.entries.borrow()[at].clone(),
                _ => self.text(),
            };
            self.entry.clipboard().set_text(&copied);
            if letter == gdk::Key::x {
                match picked {
                    Picked::One(at) => self.remove(at),
                    _ => self.set(Vec::new(), ""),
                }
            }
            return Stop;
        }
        if with_control && letter == gdk::Key::a && count > 0 && self.entry.text().is_empty() {
            self.pick(Picked::All);
            return Stop;
        }
        let deletes = matches!(key, gdk::Key::BackSpace | gdk::Key::Delete);
        let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
        // Towards the first chip, which is on the right in Arabic.
        let (back, on) = match self.entry.direction() {
            gtk::TextDirection::Rtl => (gdk::Key::Right, gdk::Key::Left),
            _ => (gdk::Key::Left, gdk::Key::Right),
        };
        match picked {
            Picked::All => {
                let types = held.is_empty() && key.to_unicode().is_some_and(|c| !c.is_control());
                if deletes && held.is_empty() {
                    self.set(Vec::new(), "");
                    return Stop;
                }
                // What is typed or pasted takes their place.
                if types || with_control && letter == gdk::Key::v {
                    self.set(Vec::new(), "");
                } else {
                    self.pick(Picked::Nothing);
                }
                Proceed
            }
            Picked::One(at) if held.is_empty() => {
                if deletes {
                    self.remove(at);
                } else if key == back {
                    self.pick(Picked::One(at.saturating_sub(1)));
                } else if key == on {
                    self.pick(if at + 1 < count {
                        Picked::One(at + 1)
                    } else {
                        Picked::Nothing
                    });
                } else if enter {
                    self.edit(at);
                } else {
                    self.pick(Picked::Nothing);
                    return Proceed;
                }
                Stop
            }
            _ if !held.is_empty() => Proceed,
            _ => {
                let at_start =
                    self.entry.position() == 0 && self.entry.selection_bounds().is_none();
                // The first press only picks the chip, so a stray one never
                // drops anybody.
                if count > 0 && at_start && (key == gdk::Key::BackSpace || key == back) {
                    self.pick(Picked::One(count - 1));
                    return Stop;
                }
                if enter && !self.entry.text().trim().is_empty() {
                    self.finish();
                    return Stop;
                }
                Proceed
            }
        }
    }

    fn redraw(self: &Rc<Self>) {
        for old in self.shown.take() {
            self.wrap.remove(&old);
        }
        let chips: Vec<gtk::Widget> = self
            .entries
            .borrow()
            .iter()
            .enumerate()
            .map(|(at, entry)| chip(Rc::downgrade(self), at, entry))
            .collect();
        for chip in chips.iter().rev() {
            self.wrap.prepend(chip);
        }
        self.shown.replace(chips);
    }
}

/// The chip of the recipient at `at`: its name, else its address.
fn chip(field: Weak<Chips>, at: usize, entry: &str) -> gtk::Widget {
    let chip = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    chip.add_css_class("recipient-chip");
    if !is_complete(entry) {
        chip.add_css_class("invalid");
    }
    chip.set_tooltip_text(Some(entry));
    chip.append(&super::label(&address_name(entry), &[]));
    let remove = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text(tf(
            "composer.actions.removeRecipient",
            &[("recipient", &entry)],
        ))
        .css_classes(["flat", "circular"])
        .valign(gtk::Align::Center)
        // The keyboard has Backspace for it, and stays in the text.
        .focusable(false)
        .build();
    let from = field.clone();
    remove.connect_clicked(move |_| {
        if let Some(field) = from.upgrade() {
            field.remove(at);
            field.entry.grab_focus_without_selecting();
        }
    });
    chip.append(&remove);
    let press = gtk::GestureClick::new();
    press.connect_released(move |press, times, _, _| {
        let Some(field) = field.upgrade() else { return };
        press.set_state(gtk::EventSequenceState::Claimed);
        if times == 2 {
            field.edit(at);
        } else {
            field.entry.grab_focus_without_selecting();
            field.pick(Picked::One(at));
        }
    });
    chip.add_controller(press);
    chip.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> (Vec<String>, String) {
        finished(text)
    }

    #[test]
    fn a_separator_finishes_a_recipient() {
        assert_eq!(split("bo"), (vec![], "bo".into()));
        assert_eq!(split("b@x.org"), (vec![], "b@x.org".into()));
        assert_eq!(split("b@x.org,"), (vec!["b@x.org".into()], "".into()));
        assert_eq!(split("b@x.org; ca"), (vec!["b@x.org".into()], "ca".into()));
        assert_eq!(split(""), (vec![], "".into()));
        assert_eq!(split(", "), (vec![], "".into()));
    }

    #[test]
    fn a_space_finishes_an_address_but_no_name() {
        assert_eq!(split("b@x.org "), (vec!["b@x.org".into()], "".into()));
        assert_eq!(split("Bob "), (vec![], "Bob ".into()));
        assert_eq!(split("Bob Brown <b@x"), (vec![], "Bob Brown <b@x".into()));
        assert_eq!(split("\"Doe, "), (vec![], "\"Doe, ".into()));
    }

    #[test]
    fn a_pasted_list_leaves_its_last_to_finish() {
        let (done, left) = split("a@x.org\nBob <b@x.org>\nc@x.org");
        assert_eq!(done, ["a@x.org", "Bob <b@x.org>"]);
        assert_eq!(left, "c@x.org");
    }

    #[test]
    fn a_list_opens_as_it_was_kept() {
        for list in [
            "",
            "a@x.org",
            "\"Doe, Jo\" <j@x.org>, Bob <b@x.org>",
            "a@x.org, bo",
        ] {
            let (entries, left) = opened(list);
            assert_eq!(joined(&entries, &left), list);
        }
        assert_eq!(opened("a@x.org, bo"), (vec!["a@x.org".into()], "bo".into()));
        assert_eq!(opened("a@x.org").0, ["a@x.org"]);
    }

    #[test]
    fn tells_what_mail_can_go_to() {
        assert!(is_complete("b@x.org") && is_complete("\"Doe, Jo\" <j@x.org>"));
        assert!(!is_complete("bob") && !is_complete("Bob <bob>") && !is_complete("b@"));
    }
}
