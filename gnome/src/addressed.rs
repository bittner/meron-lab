//! Whom a message is from and to, all of them: what the chevron after the
//! sender's name in a bubble opens, as in Meron.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::Value;

use super::i18n::{t, tf};
use super::menus::{self, Item};
use super::{Window, label, str_of};
use crate::compose::{address_as_written, address_name, bare_address, split_addresses};

/// How many of a list's addresses show before the rest is asked for.
const SHOWN: usize = 6;

/// Whom a message went to, by name, each once.
pub fn recipients(message: &Value) -> String {
    let mut seen = Vec::new();
    let mut names = Vec::new();
    for entry in ["to", "cc"]
        .iter()
        .flat_map(|key| split_addresses(&str_of(message, key)))
    {
        let address = bare_address(&entry);
        if address.is_empty() || seen.contains(&address) {
            continue;
        }
        let name = address_name(&entry);
        names.push(if name == address {
            address.split('@').next().unwrap_or_default().to_string()
        } else {
            name
        });
        seen.push(address);
    }
    names.join(", ")
}

/// The lists of addresses a message has, named.
fn lists(message: &Value) -> Vec<(&'static str, String)> {
    let (name, address) = (str_of(message, "from_name"), str_of(message, "from_addr"));
    let from = if name.is_empty() {
        address.clone()
    } else {
        crate::compose::named_address(&name, &address)
    };
    let mut lists = vec![
        (t("composer.fields.from"), from),
        (t("composer.fields.to"), str_of(message, "to")),
        (t("composer.fields.cc"), str_of(message, "cc")),
        (t("composer.fields.bcc"), str_of(message, "bcc")),
    ];
    let reply_to = str_of(message, "reply_to");
    // Only said when an answer goes elsewhere.
    let elsewhere = split_addresses(&reply_to)
        .iter()
        .any(|entry| bare_address(entry) != address.to_lowercase());
    if message["outgoing"] != true && elsewhere {
        lists.push((t("chat.replyTo"), reply_to));
    }
    lists.retain(|(_, list)| !list.trim().is_empty());
    lists
}

impl Window {
    /// The chevron after a message's sender.
    pub fn addressed_button(self: &Rc<Self>, message: &Value) -> gtk::MenuButton {
        let button = gtk::MenuButton::builder()
            .icon_name("pan-down-symbolic")
            .tooltip_text(t("chat.showDetails"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular", "addressed"])
            .build();
        button.connect_active_notify(|button| {
            button.set_tooltip_text(Some(if button.is_active() {
                t("chat.hideDetails")
            } else {
                t("chat.showDetails")
            }));
        });
        let (w, message) = (Rc::downgrade(self), message.clone());
        // Made as it is opened: few are.
        button.set_create_popup_func(move |button| {
            if let Some(w) = w.upgrade() {
                button.set_popover(Some(&w.addressed(&message)));
            }
        });
        button
    }

    fn addressed(self: &Rc<Self>, message: &Value) -> gtk::Popover {
        let popover = gtk::Popover::new();
        let grid = gtk::Grid::builder()
            .column_spacing(10)
            .row_spacing(8)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        for (at, (name, list)) in lists(message).into_iter().enumerate() {
            let name = label(name, &["caption-heading", "dim-label"]);
            name.set_valign(gtk::Align::Start);
            name.set_margin_top(6);
            grid.attach(&name, 0, at as i32, 1, 1);
            let entries = adw::WrapBox::builder()
                .child_spacing(4)
                .line_spacing(4)
                .hexpand(true)
                .build();
            let all = split_addresses(&list);
            for (at, entry) in all.iter().enumerate() {
                let entry = self.address(entry, &popover);
                entry.set_visible(at < SHOWN);
                entries.append(&entry);
            }
            if all.len() > SHOWN {
                entries.append(&the_rest(&entries, all.len() - SHOWN));
            }
            grid.attach(&entries, 1, at as i32, 1, 1);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(260)
            .width_request(400)
            .child(&grid)
            .build();
        popover.set_child(Some(&scroll));
        popover
    }

    /// One address: a click copies it without its name, and the button after
    /// it opens its contact. A right click on either offers these, and to copy
    /// the name too.
    fn address(self: &Rc<Self>, entry: &str, popover: &gtk::Popover) -> gtk::Box {
        let whole = entry.trim().to_string();
        let name = label(&address_name(entry), &["caption"]);
        name.set_max_width_chars(28);
        let done = gtk::Image::from_icon_name("edit-copy-symbolic");
        done.set_pixel_size(12);
        let inside = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        inside.append(&name);
        inside.append(&done);
        let copies = if bare_address(entry).contains('@') {
            t("chat.copyEmailAddress")
        } else {
            t("chat.copyFullAddress")
        };
        let copy = gtk::Button::builder()
            .child(&inside)
            .tooltip_text(format!("{copies}\n{whole}"))
            .css_classes(["address"])
            .build();
        copy.update_property(&[gtk::accessible::Property::Label(&format!(
            "{copies}: {whole}"
        ))]);
        let address = bare_address(entry);
        // A feed's sender has no address to copy alone.
        let copied = if address.contains('@') {
            address_as_written(entry).to_string()
        } else {
            whole.clone()
        };
        copy.connect_clicked(move |copy| {
            copy.clipboard().set_text(&copied);
            done.set_icon_name(Some("object-select-symbolic"));
            let done = done.downgrade();
            glib::timeout_add_seconds_local_once(2, move || {
                if let Some(done) = done.upgrade() {
                    done.set_icon_name(Some("edit-copy-symbolic"));
                }
            });
        });
        let both = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        both.append(&copy);
        if address.contains('@') {
            self.offer_address(&both, entry, popover);
            let open = gtk::Button::builder()
                .icon_name("avatar-default-symbolic")
                .tooltip_text(t("contacts.open"))
                .css_classes(["flat", "circular", "addressed", "address-contact"])
                .valign(gtk::Align::Center)
                .build();
            let (w, popover) = (Rc::downgrade(self), popover.downgrade());
            let entry = entry.to_string();
            open.connect_clicked(move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                if let Some(w) = w.upgrade() {
                    w.show_contact(address_as_written(&entry));
                }
            });
            both.append(&open);
        }
        both
    }

    /// The menu of an address, by a right click, a long press or the menu
    /// key on `part`.
    fn offer_address(self: &Rc<Self>, part: &gtk::Box, entry: &str, popover: &gtk::Popover) {
        let (w, popover, entry) = (
            Rc::downgrade(self),
            popover.downgrade(),
            entry.trim().to_string(),
        );
        let offer = move |part: Option<gtk::Widget>, x: f64, y: f64| {
            let Some(part) = part.and_downcast::<gtk::Box>() else {
                return;
            };
            let address = bare_address(&entry);
            let copy = |text: &str, copied: &str| {
                let (clipboard, copied) = (part.clipboard(), copied.to_string());
                Item::new("edit-copy-symbolic", text, move || {
                    clipboard.set_text(&copied);
                })
            };
            let mut copies = vec![copy(t("chat.copyEmailAddress"), address_as_written(&entry))];
            if address_name(&entry) != address {
                copies.push(copy(t("chat.copyFullAddress"), &entry));
            }
            let (w, popover, entry) = (w.clone(), popover.clone(), entry.clone());
            let open = Item::new("avatar-default-symbolic", t("contacts.open"), move || {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                if let Some(w) = w.upgrade() {
                    w.show_contact(address_as_written(&entry));
                }
            });
            let menu = menus::popover(&vec![copies, vec![open]]);
            let spot = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
            menus::show_at(&menu, &part, &spot);
        };
        let offer = Rc::new(offer);
        // Before the buttons in it take the press.
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let offered = offer.clone();
        click.connect_pressed(move |click, _, x, y| {
            click.set_state(gtk::EventSequenceState::Claimed);
            offered(click.widget(), x, y);
        });
        part.add_controller(click);
        let offered = offer.clone();
        let press = gtk::GestureLongPress::builder()
            .touch_only(true)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        press.connect_pressed(move |press, x, y| {
            press.set_state(gtk::EventSequenceState::Claimed);
            offered(press.widget(), x, y);
        });
        part.add_controller(press);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |keys, key, _, held| {
            let asks = key == gdk::Key::Menu
                || (key == gdk::Key::F10 && held.contains(gdk::ModifierType::SHIFT_MASK));
            // In the menu itself, it is open already.
            let on_it = keys
                .widget()
                .and_then(|part| Some((part.root()?.focus()?, part)))
                .is_some_and(|(focus, part)| focus.parent().is_some_and(|parent| parent == part));
            if !asks || !on_it {
                return glib::Propagation::Proceed;
            }
            let below = keys.widget().map_or(0, |part| part.height());
            offer(keys.widget(), 0.0, f64::from(below));
            glib::Propagation::Stop
        });
        part.add_controller(keys);
    }
}

/// Shows the `more` addresses of a long list, and hides them again.
fn the_rest(entries: &adw::WrapBox, more: usize) -> gtk::ToggleButton {
    let count = tf("common.moreCount", &[("count", &more)]);
    let button = gtk::ToggleButton::builder()
        .label(&count)
        .css_classes(["address"])
        .build();
    let entries = entries.downgrade();
    button.connect_toggled(move |button| {
        let open = button.is_active();
        button.set_label(if open { t("common.showLess") } else { &count });
        let mut child = entries.upgrade().and_then(|entries| entries.first_child());
        let mut at = 0;
        while let Some(entry) = child {
            child = entry.next_sibling();
            entry.set_visible(open || at < SHOWN || entry == *button);
            at += 1;
        }
    });
    button
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_address_keeps_its_capitals_to_be_copied() {
        assert_eq!(address_as_written("Ann <Ann@a.test>"), "Ann@a.test");
        assert_eq!(address_as_written(" Bo@b.test "), "Bo@b.test");
        assert_eq!(bare_address("Ann <Ann@a.test>"), "ann@a.test");
    }

    #[test]
    fn names_each_recipient_once() {
        let message = json!({
            "to": "\"Lee, Ann\" <ann@a.test>, bo@b.test",
            "cc": "Ann <ANN@a.test>, Cy <cy@c.test>",
        });
        assert_eq!(recipients(&message), "Lee, Ann, bo, Cy");
    }

    #[test]
    fn says_where_an_answer_goes_only_when_elsewhere() {
        let mut message = json!({ "from_addr": "Ann@a.test", "reply_to": "Ann <ann@a.test>" });
        assert_eq!(lists(&message).len(), 1);
        message["reply_to"] = json!("Team <team@a.test>, Ann <ann@a.test>");
        assert_eq!(lists(&message).len(), 2);
        message["reply_to"] = json!("list@a.test");
        assert_eq!(lists(&message).len(), 2);
        message["outgoing"] = json!(true);
        assert_eq!(lists(&message).len(), 1);
    }
}
