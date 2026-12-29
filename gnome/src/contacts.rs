//! Contacts: everyone in the address books and in mail, listed at the side;
//! a card for each with what is saved about them, a private note and their
//! mail; and writing them in an address book, as in Meron.

use super::i18n::{because, fill_in, plain, t, tf};
use super::panels::address_line;
use super::{Target, Window, ask, feeds, forms, label, str_of};
use crate::compose::Draft;
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

/// The address book on this computer, which never syncs.
pub const LOCAL: &str = "local";

/// How many of a contact's conversations their card lists.
const RECENT: u32 = 15;

/// Where a contact is or can be kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Book {
    pub id: String,
    pub name: String,
}

/// A book as a list names it: with the account it is in.
fn book_name(id: &str, name: &str, account: &str) -> String {
    if id == LOCAL {
        t("contacts.localBook").to_string()
    } else if account.is_empty() || name.contains(account) {
        // Some servers name the book after the account already.
        name.to_string()
    } else {
        format!("{name} · {account}")
    }
}

/// The books in use, of `carddav.accounts`' answer.
fn books_of(answer: &Value) -> Vec<Book> {
    let mut books = Vec::new();
    for account in answer["accounts"].as_array().into_iter().flatten() {
        for book in account["books"].as_array().into_iter().flatten() {
            if book["enabled"] == true {
                let id = str_of(book, "id");
                books.push(Book {
                    name: book_name(&id, &str_of(book, "name"), &str_of(account, "username")),
                    id,
                });
            }
        }
    }
    books
}

/// Where a new contact goes unless told otherwise: a synced book over this
/// computer's, since someone who keeps contacts on a server shouldn't save
/// here by accident.
fn usual_book(books: &[Book], shown: &str) -> usize {
    books
        .iter()
        .position(|book| book.id == shown)
        .or_else(|| books.iter().position(|book| book.id != LOCAL))
        .unwrap_or(0)
}

fn note_key(address: &str) -> String {
    format!("contact_note:{}", address.trim().to_lowercase())
}

fn emails_of(contact: &Value) -> Vec<String> {
    contact["emails"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

/// Names in a drop-down, cut short rather than widening what holds it.
pub fn short_names() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&label("", &[])));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let name = item.item().and_downcast::<gtk::StringObject>();
        if let (Some(name), Some(label)) = (name, item.child().and_downcast::<gtk::Label>()) {
            label.set_label(&name.string());
        }
    });
    factory
}

/// A note typed and not saved yet.
pub type Typed = Rc<RefCell<Option<String>>>;

/// A field for a note of several lines.
fn note_field(text: &str) -> (gtk::TextView, gtk::ScrolledWindow) {
    let field = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(12)
        .bottom_margin(12)
        .left_margin(12)
        .right_margin(12)
        .accepts_tab(false)
        .build();
    field.add_css_class("compose-body");
    field.buffer().set_text(text);
    field.update_property(&[gtk::accessible::Property::Label(t("contacts.editorNote"))]);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(90)
        .max_content_height(220)
        .propagate_natural_height(true)
        .child(&field)
        .css_classes(["card"])
        .build();
    (field, scroll)
}

fn text_of(buffer: &gtk::TextBuffer) -> String {
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
    text.trim().to_string()
}

/// Hears when something changed.
type Then = Rc<dyn Fn()>;
type Run = Box<dyn Fn(&Rc<Window>)>;

/// What a new contact starts from.
#[derive(Default)]
pub struct Start {
    pub name: String,
    pub email: String,
}

impl Window {
    /// The list at the side: everyone, or one address book.
    pub fn load_contacts(self: Rc<Self>) {
        let query = self.panels.contacts_search.text().to_string();
        glib::spawn_future_local(async move {
            self.show_books().await;
            let book = self.panels.contacts_book.borrow().clone();
            let result = if book.is_empty() {
                let params = json!({ "query": query, "limit": 1000, "directory": true });
                self.core.call("mail.suggestContacts", params).await
            } else {
                self.book_contacts(&book, &query).await
            };
            // Overtaken by more typing, or another book.
            if self.panels.contacts_search.text() != query
                || *self.panels.contacts_book.borrow() != book
            {
                return;
            }
            let contacts = match result {
                Ok(result) => result["contacts"].as_array().cloned().unwrap_or_default(),
                Err(err) => return self.say(&plain(&err)),
            };
            let list = &self.panels.contacts_list;
            list.remove_all();
            for contact in &contacts {
                let addr = str_of(contact, "addr");
                let name = str_of(contact, "name");
                let shown = if name.is_empty() { addr.clone() } else { name };
                let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
                text.set_valign(gtk::Align::Center);
                text.append(&label(&shown, &[]));
                // Named by their address, it isn't said twice.
                if addr.is_empty() {
                    text.append(&label(t("contacts.noEmail"), &["caption", "dim-label"]));
                } else if addr != shown {
                    text.append(&label(&addr, &["caption", "dim-label"]));
                }
                let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                let avatar = crate::avatar::new(32, Some(&shown), true);
                self.picture(&avatar, &addr);
                row_box.append(&avatar);
                row_box.append(&text);
                list.append(&gtk::ListBoxRow::builder().child(&row_box).build());
            }
            if contacts.is_empty() {
                let none = label(
                    if query.is_empty() {
                        t("contacts.empty")
                    } else {
                        t("chats.noResults")
                    },
                    &["dim-label"],
                );
                none.set_xalign(0.5);
                none.set_margin_top(24);
                list.append(
                    &gtk::ListBoxRow::builder()
                        .child(&none)
                        .activatable(false)
                        .selectable(false)
                        .build(),
                );
            }
            *self.panels.contacts.borrow_mut() = contacts;
        });
    }

    /// An address book's contacts, all pages of them, as the list shows them:
    /// each by their first address.
    async fn book_contacts(&self, book: &str, query: &str) -> Result<Value, String> {
        let mut contacts = Vec::new();
        loop {
            let params = json!({ "book_id": book, "query": query, "offset": contacts.len() });
            let page = self.core.call("carddav.contacts", params).await?;
            let found = page["contacts"].as_array().cloned().unwrap_or_default();
            let more = page["more"] == true && !found.is_empty();
            for mut contact in found {
                let first = emails_of(&contact).into_iter().next().unwrap_or_default();
                contact["addr"] = json!(first);
                contact["book_id"] = json!(book);
                contacts.push(contact);
            }
            if !more || self.panels.contacts_search.text() != query {
                return Ok(json!({ "contacts": contacts }));
            }
        }
    }

    async fn books(&self) -> Vec<Book> {
        match self.core.call("carddav.accounts", json!({})).await {
            Ok(answer) => books_of(&answer),
            Err(err) => {
                eprintln!("meron-gnome: carddav.accounts: {err}");
                Vec::new()
            }
        }
    }

    /// Offer the books in use over the list.
    async fn show_books(self: &Rc<Self>) {
        let books = self.books().await;
        if *self.panels.contact_books.borrow() == books {
            return;
        }
        let mut names = vec![t("contacts.allContacts")];
        names.extend(books.iter().map(|book| book.name.as_str()));
        let shown = self.panels.contacts_book.borrow().clone();
        // One switched off or removed is no longer shown.
        let at = books
            .iter()
            .position(|book| book.id == shown)
            .map_or(0, |at| at + 1);
        if at == 0 {
            self.panels.contacts_book.borrow_mut().clear();
        }
        let model = gtk::StringList::new(&names);
        self.panels.contact_books.replace(books);
        // The choice as it is, not one made: nothing reads it in between.
        self.panels.contacts_books_quiet.set(true);
        self.panels.contacts_books.set_model(Some(&model));
        self.panels.contacts_books.set_selected(at as u32);
        self.panels.contacts_books_quiet.set(false);
    }

    /// Another address book was chosen over the list.
    pub fn book_chosen(self: &Rc<Self>) {
        if self.panels.contacts_books_quiet.get() {
            return;
        }
        let at = self.panels.contacts_books.selected() as usize;
        let id = at
            .checked_sub(1)
            .and_then(|at| Some(self.panels.contact_books.borrow().get(at)?.id.clone()))
            .unwrap_or_default();
        self.panels.contacts_book.replace(id);
        self.clone().load_contacts();
    }

    /// Address books changed, here or by syncing.
    pub fn contacts_changed(self: &Rc<Self>) {
        if self.panel() == "contacts" {
            self.clone().load_contacts();
        }
    }

    /// A contact pressed in the list: their card, or, saved without an
    /// address, what is saved.
    pub fn contact_pressed(self: &Rc<Self>, contact: &Value) {
        let addr = str_of(contact, "addr");
        if !addr.is_empty() {
            self.contact_card(&addr, &str_of(contact, "name"));
            return;
        }
        let mut card = contact.clone();
        let id = str_of(contact, "book_id");
        let books = self.panels.contact_books.borrow();
        let name = books.iter().find(|book| book.id == id);
        card["book_name"] = json!(name.map(|book| book.name.clone()).unwrap_or_default());
        drop(books);
        self.edit_contact(Some(card), Start::default(), Rc::new(|| {}));
    }

    /// Whether a private note is typed and not saved.
    pub fn has_unsaved_note(&self) -> bool {
        let note = self.panels.note.borrow();
        note.as_ref()
            .is_some_and(|(_, typed)| typed.borrow().is_some())
    }

    /// Save the private note being typed, for a session that is ending.
    pub async fn save_note(&self) {
        let note = self.panels.note.borrow().clone();
        if let Some((key, typed)) = note {
            let text = typed.borrow().clone();
            if let Some(text) = text {
                let _ = self.set_note(&key, &text).await;
            }
        }
    }

    /// Do `then` with the contact shown gone, asked about first when that
    /// loses a note being typed.
    pub fn after_contact(self: &Rc<Self>, then: impl FnOnce(&Rc<Self>) + 'static) {
        if !self.has_unsaved_note() {
            self.panels.note.take();
            return then(self);
        }
        let w = self.clone();
        glib::spawn_future_local(async move {
            if forms::sure_to_lose(&w.window).await {
                w.panels.note.take();
                then(&w);
            }
        });
    }

    /// Back from a contact to the list.
    pub fn leave_contact(&self) {
        self.panels.note.take();
        self.panels.contacts_views.set_visible_child_name("list");
        self.panels.contact_place.set_child(None::<&gtk::Widget>);
    }

    /// Everything about the contact at `address`, in place of the list, as in
    /// Meron.
    pub fn contact_card(self: &Rc<Self>, address: &str, name: &str) {
        let page = adw::PreferencesPage::new();
        page.set_vexpand(true);
        let back = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("go-previous-symbolic")
                    .label(t("buttons.back"))
                    .build(),
            )
            .halign(gtk::Align::Start)
            .css_classes(["flat", "contact-back"])
            .build();
        let w = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.after_contact(|w| {
                    w.leave_contact();
                    w.panels
                        .contacts_list
                        .child_focus(gtk::DirectionType::TabForward);
                });
            }
        });
        let view = gtk::Box::new(gtk::Orientation::Vertical, 0);
        view.append(&back);
        view.append(&page);
        let keys = gtk::EventControllerKey::new();
        let leaving = back.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| match leaving.upgrade() {
            Some(back) if key == gtk::gdk::Key::Escape => {
                back.emit_clicked();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        view.add_controller(keys);
        // Held by the page alone: their buttons hold what fills it.
        let shown: Rc<RefCell<Vec<glib::WeakRef<adw::PreferencesGroup>>>> = Rc::default();
        // A private note typed and not saved, for when the card is redrawn.
        let typed: Typed = Rc::default();
        let again: Rc<RefCell<Option<Then>>> = Rc::default();
        let fill: Rc<dyn Fn()> = {
            let (w, page, back) = (Rc::downgrade(self), page.downgrade(), back.downgrade());
            let (address, name) = (address.trim().to_string(), name.to_string());
            let again = Rc::downgrade(&again);
            Rc::new(move || {
                let (Some(w), Some(again)) = (w.upgrade(), again.upgrade()) else {
                    return;
                };
                let Some(again) = again.borrow().clone() else {
                    return;
                };
                let (address, name) = (address.clone(), name.clone());
                let (shown, typed) = (shown.clone(), typed.clone());
                let (page, back) = (page.clone(), back.clone());
                glib::spawn_future_local(async move {
                    let groups = w.card_groups(&address, &name, &typed, again).await;
                    let (Some(page), Some(back)) = (page.upgrade(), back.upgrade()) else {
                        return;
                    };
                    // Another contact's card is there by now.
                    if page.root().is_none() {
                        return;
                    }
                    let note = (note_key(&address), typed.clone());
                    w.panels.note.replace(Some(note));
                    // What had the focus is about to go. Kept in the card, so
                    // that Escape still leaves it.
                    let focus = gtk::prelude::GtkWindowExt::focus(&w.window);
                    if focus.is_some_and(|focus| focus.is_ancestor(&page)) {
                        back.grab_focus();
                    }
                    for old in shown.take().iter().filter_map(glib::WeakRef::upgrade) {
                        page.remove(&old);
                    }
                    for group in &groups {
                        page.add(group);
                    }
                    shown.replace(groups.iter().map(|group| group.downgrade()).collect());
                });
            })
        };
        again.replace(Some(fill.clone()));
        fill();
        view.connect_destroy(move |_| {
            again.take();
        });
        self.panels.contact_place.set_child(Some(&view));
        self.panels.contacts_views.set_visible_child_name("contact");
        back.grab_focus();
    }

    async fn card_groups(
        self: &Rc<Self>,
        address: &str,
        name: &str,
        typed: &Typed,
        again: Rc<dyn Fn()>,
    ) -> Vec<adw::PreferencesGroup> {
        let cards = self
            .core
            .call("carddav.cardsFor", json!({ "email": address }))
            .await;
        let cards = match cards {
            Ok(answer) => answer["cards"].as_array().cloned().unwrap_or_default(),
            Err(err) => {
                self.say(&because(t("mobile.status.loadFailed"), &err));
                Vec::new()
            }
        };
        let key = note_key(address);
        let note = self
            .core
            .call("contacts.noteGet", json!({ "keys": [key] }))
            .await;
        let threads = self
            .core
            .call(
                "mail.contactThreads",
                json!({ "addr": address, "limit": RECENT }),
            )
            .await;
        // The name saved wins over the one a mail came with.
        let name = cards
            .iter()
            .map(|card| str_of(card, "name"))
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| name.to_string());
        let name = if name.is_empty() {
            address.to_string()
        } else {
            name
        };
        let mut groups = vec![self.card_head(address, &name)];

        for card in &cards {
            let group = adw::PreferencesGroup::builder()
                .title(glib::markup_escape_text(&book_name(
                    &str_of(card, "book_id"),
                    &str_of(card, "book_name"),
                    &str_of(card, "account"),
                )))
                .build();
            let row = adw::ActionRow::builder()
                .title(str_of(card, "name"))
                .subtitle(emails_of(card).join("\n"))
                .use_markup(false)
                .subtitle_selectable(true)
                .build();
            let edit = gtk::Button::builder()
                .icon_name("document-edit-symbolic")
                .tooltip_text(t("contacts.editContact"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let (w, own, then) = (self.clone(), card.clone(), again.clone());
            edit.connect_clicked(move |_| {
                w.edit_contact(Some(own.clone()), Start::default(), then.clone());
            });
            row.add_suffix(&edit);
            group.add(&row);
            let kept = str_of(card, "note");
            if !kept.trim().is_empty() {
                group.add(
                    &adw::ActionRow::builder()
                        .title(t("contacts.editorNote"))
                        .subtitle(kept.trim())
                        .use_markup(false)
                        .subtitle_selectable(true)
                        .css_classes(["property"])
                        .build(),
                );
            }
            groups.push(group);
        }
        if cards.is_empty() && self.core.offers("carddav.createContact") {
            let group = adw::PreferencesGroup::new();
            let save = adw::ButtonRow::builder()
                .title(t("contacts.saveToAddressBook"))
                .start_icon_name("contact-new-symbolic")
                .build();
            let (w, email, called, then) = (
                self.clone(),
                address.to_string(),
                name.clone(),
                again.clone(),
            );
            save.connect_activated(move |_| {
                let start = Start {
                    name: if called == email {
                        String::new()
                    } else {
                        called.clone()
                    },
                    email: email.clone(),
                };
                w.edit_contact(None, start, then.clone());
            });
            group.add(&save);
            groups.push(group);
        }
        match note {
            Ok(note) => {
                let note = str_of(&note["prefs"], &key);
                groups.push(self.private_note(&key, &note, cards.first(), typed, again));
            }
            // Shown empty, saving would replace one unseen.
            Err(err) => self.say(&because(t("mobile.status.loadFailed"), &err)),
        }
        if let Ok(threads) = threads {
            let threads = threads["threads"].as_array().cloned().unwrap_or_default();
            groups.push(self.recent_threads(&threads));
        }
        groups
    }

    fn card_head(self: &Rc<Self>, address: &str, name: &str) -> adw::PreferencesGroup {
        let avatar = crate::avatar::new(72, Some(name), true);
        self.picture(&avatar, address);
        let names = gtk::Box::new(gtk::Orientation::Vertical, 6);
        names.append(&avatar);
        // The address is a click away from being copied, also where it is all
        // the name there is.
        let copy = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(t("chat.copyEmailAddress"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular", "copy-address"])
            .build();
        let (w, copied) = (Rc::downgrade(self), address.to_string());
        copy.connect_clicked(move |button| {
            button.clipboard().set_text(&copied);
            if let Some(w) = w.upgrade() {
                w.say(t("common.copied"));
            }
        });
        let line = gtk::Box::builder()
            .spacing(2)
            .halign(gtk::Align::Center)
            .build();
        let title = label(name, &["title-2"]);
        title.set_xalign(0.5);
        if name == address {
            line.append(&title);
        } else {
            names.append(&title);
            let below = label(address, &["dim-label"]);
            below.set_xalign(0.5);
            below.set_selectable(true);
            line.append(&below);
        }
        line.append(&copy);
        names.append(&line);
        // One under the other where they are too long for the panel.
        let buttons = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .align(0.5)
            .margin_top(6)
            .build();
        let button = |icon: &str, text: &str, run: Run| {
            let button = gtk::Button::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name(icon)
                        .label(text)
                        .build(),
                )
                .build();
            let w = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(w) = w.upgrade() {
                    w.uncover();
                    run(&w);
                }
            });
            buttons.append(&button);
        };
        let line = address_line(&json!({ "addr": address, "name": name }));
        button(
            "document-edit-symbolic",
            t("contacts.notesWrite"),
            Box::new(move |w| {
                w.compose(Draft::to(&line));
            }),
        );
        let with = address.to_string();
        button(
            "system-search-symbolic",
            t("mobile.mail.searchMail"),
            Box::new(move |w| w.messages_with(&with)),
        );
        names.append(&buttons);
        let group = adw::PreferencesGroup::new();
        group.add(&names);
        group
    }

    /// The note kept beside the address books. It can move to the contact in an
    /// address book, where whoever shares the book sees it.
    fn private_note(
        self: &Rc<Self>,
        key: &str,
        note: &str,
        card: Option<&Value>,
        typed: &Typed,
        again: Rc<dyn Fn()>,
    ) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(t("contacts.notes"))
            .description("")
            .build();
        let (field, scroll) = note_field(note);
        let save = gtk::Button::builder()
            .label(t("contacts.notesSave"))
            .css_classes(["suggested-action"])
            .sensitive(false)
            .build();
        let buttons = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::End)
            .margin_top(6)
            .build();
        let before = Rc::new(RefCell::new(note.trim().to_string()));
        let (saving, old, unsaved) = (save.downgrade(), before.clone(), typed.clone());
        field.buffer().connect_changed(move |buffer| {
            let text = text_of(buffer);
            let changed = text != *old.borrow();
            if let Some(save) = saving.upgrade() {
                save.set_sensitive(changed);
            }
            unsaved.replace(changed.then_some(text));
        });
        if let Some(card) = card.filter(|_| !note.trim().is_empty()) {
            let move_it = gtk::Button::builder()
                .label(t("contacts.saveToAddressBook"))
                .css_classes(["flat"])
                .build();
            let (w, card, key, note) = (
                self.clone(),
                card.clone(),
                key.to_string(),
                note.trim().to_string(),
            );
            let then = again.clone();
            move_it.connect_clicked(move |_| {
                let (w, card, key, note, then) = (
                    w.clone(),
                    card.clone(),
                    key.clone(),
                    note.clone(),
                    then.clone(),
                );
                glib::spawn_future_local(async move {
                    if let Err(err) = w.move_note(&card, &key, &note).await {
                        w.say_in_front(&because(t("contacts.moveNoteFailed"), &err));
                    }
                    then();
                });
            });
            buttons.append(&move_it);
            // What moves is what is saved.
            let (moving, old) = (move_it.downgrade(), before.clone());
            field.buffer().connect_changed(move |buffer| {
                if let Some(button) = moving.upgrade() {
                    button.set_sensitive(text_of(buffer) == *old.borrow());
                }
            });
        }
        buttons.append(&save);
        let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
        all.append(&scroll);
        all.append(&buttons);
        group.add(&all);
        forms::submit_on_shortcut(&all, &save);

        let (w, key, buffer) = (self.clone(), key.to_string(), field.buffer());
        let left = typed.borrow().clone();
        if let Some(left) = left {
            buffer.set_text(&left);
        }
        let typed = typed.clone();
        save.connect_clicked(move |save| {
            let (w, key, text) = (w.clone(), key.clone(), text_of(&buffer));
            let typed = typed.clone();
            let (save, before, again) = (save.clone(), before.clone(), again.clone());
            save.set_sensitive(false);
            glib::spawn_future_local(async move {
                match w.set_note(&key, &text).await {
                    Ok(()) => {
                        // Unless more was typed as it was saved.
                        typed.borrow_mut().take_if(|typed| *typed == text);
                        before.replace(text);
                        again();
                    }
                    Err(err) => {
                        save.set_sensitive(true);
                        w.say(&because(t("contacts.notesSaveError"), &err));
                    }
                }
            });
        });
        group
    }

    async fn set_note(&self, key: &str, text: &str) -> Result<(), String> {
        let params = json!({ "key": key, "value": text });
        self.core.call("contacts.noteSet", params).await.map(drop)
    }

    /// Put a private note after the one the contact has in an address book.
    async fn move_note(&self, card: &Value, key: &str, note: &str) -> Result<(), String> {
        let local = str_of(card, "book_id") == LOCAL;
        let book = book_name(
            &str_of(card, "book_id"),
            &str_of(card, "book_name"),
            &str_of(card, "account"),
        );
        let body = if local {
            tf("contacts.moveNoteConfirmLocal", &[("book", &book)])
        } else {
            tf("contacts.moveNoteConfirm", &[("book", &book)])
        };
        if !ask::confirm(
            &self.front(),
            t("contacts.moveNoteTitle"),
            &body,
            t("contacts.moveNoteConfirmLabel"),
            false,
        )
        .await
        {
            return Ok(());
        }
        let had = str_of(card, "note");
        let both: Vec<&str> = [had.trim(), note]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        let params = json!({
            "book_id": card["book_id"],
            "contact_id": card["id"],
            "version": card["version"],
            "name": card["name"],
            "emails": card["emails"],
            "note": both.join("\n\n"),
        });
        self.core.call("carddav.updateContact", params).await?;
        // Only once it is there does it go from here.
        self.set_note(key, "").await
    }

    fn recent_threads(self: &Rc<Self>, threads: &[Value]) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(t("contacts.recentConversations"))
            .build();
        if threads.is_empty() {
            group.set_description(Some(t("contacts.noConversations")));
        }
        for thread in threads {
            let subject = match str_of(thread, "subject") {
                subject if subject.is_empty() => t("threads.noSubject").to_string(),
                subject => subject,
            };
            let row = adw::ActionRow::builder()
                .title(&subject)
                .title_lines(1)
                .use_markup(false)
                .activatable(true)
                .build();
            let date = thread["date"].as_i64().unwrap_or(0);
            if date > 0 {
                row.set_subtitle(&super::long_date(date));
            }
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let (w, thread) = (Rc::downgrade(self), thread.clone());
            row.connect_activated(move |_| {
                let Some(w) = w.upgrade() else { return };
                w.uncover();
                if w.on_calendar() {
                    w.leave_full_calendar();
                }
                w.clone().open_thread(thread.clone(), Target::NewTab);
            });
            group.add(&row);
        }
        group
    }

    /// Write a contact in an address book: `card` as it is there, or a new
    /// one. `then` hears when it changed.
    pub fn edit_contact(self: &Rc<Self>, card: Option<Value>, start: Start, then: Rc<dyn Fn()>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let books = w.books().await;
            if books.is_empty() {
                w.say(t("contacts.addressBooksAdd"));
                return;
            }
            w.contact_form(card, start, books, then);
        });
    }

    fn contact_form(
        self: &Rc<Self>,
        card: Option<Value>,
        start: Start,
        books: Vec<Book>,
        then: Rc<dyn Fn()>,
    ) {
        let old = card.clone().unwrap_or_default();
        let name = adw::EntryRow::builder()
            .title(t("contacts.editorName"))
            .text(if card.is_some() {
                str_of(&old, "name")
            } else {
                start.name
            })
            .build();
        let who = adw::PreferencesGroup::new();
        who.add(&name);
        let addresses = adw::PreferencesGroup::builder()
            .title(t("contacts.editorEmails"))
            .build();
        // Emptied, an address goes; there is always one more to fill in.
        let fields: Rc<RefCell<Vec<adw::EntryRow>>> = Rc::default();
        let add_field: Rc<dyn Fn(&str)> = {
            let (addresses, fields) = (addresses.downgrade(), Rc::downgrade(&fields));
            Rc::new(move |text| {
                let (Some(addresses), Some(fields)) = (addresses.upgrade(), fields.upgrade())
                else {
                    return;
                };
                let field = adw::EntryRow::builder()
                    .title(t("accounts.fields.emailAddress"))
                    .text(text)
                    .input_purpose(gtk::InputPurpose::Email)
                    .build();
                addresses.add(&field);
                fields.borrow_mut().push(field);
            })
        };
        let mut known = emails_of(&old);
        if known.is_empty() {
            known.push(start.email);
        }
        for email in &known {
            add_field(email);
        }
        let more = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(t("contacts.editorAddEmail"))
            .css_classes(["flat"])
            .build();
        let adding = add_field.clone();
        more.connect_clicked(move |_| adding(""));
        addresses.set_header_suffix(Some(&more));

        let noted = adw::PreferencesGroup::builder()
            .title(t("contacts.editorNote"))
            .build();
        let (field, scroll) = note_field(&str_of(&old, "note"));
        // A contact opened from the book's own list comes without its note.
        let has_note = card.as_ref().is_none_or(|card| card["note"].is_string());
        noted.set_visible(has_note);
        noted.add(&scroll);
        let place = adw::PreferencesGroup::new();
        let names: Vec<&str> = books.iter().map(|book| book.name.as_str()).collect();
        let book = adw::ComboRow::builder()
            .title(t("contacts.editorBook"))
            .model(&gtk::StringList::new(&names))
            .selected(usual_book(&books, &self.panels.contacts_book.borrow()) as u32)
            .build();
        let delete = adw::ButtonRow::builder()
            .title(t("contacts.editorDelete"))
            .build();
        delete.add_css_class("destructive-action");
        if card.is_some() {
            place.add(&delete);
        } else {
            place.add(&book);
        }

        // One for this contact, so a create sent twice makes one card.
        let creation_id = glib::uuid_string_random().to_string();
        let (w, first, buffer) = (self.clone(), name.clone(), field.buffer());
        let (is_new, before, done) = (card.is_none(), old.clone(), then.clone());
        let (dialog, save) = feeds::form(
            if is_new {
                t("contacts.newContact")
            } else {
                t("contacts.editContact")
            },
            t("buttons.save"),
            &[&who, &addresses, &noted, &place],
            move || {
                let called = name.text().trim().to_string();
                let emails: Vec<String> = fields
                    .borrow()
                    .iter()
                    .map(|field| field.text().trim().to_string())
                    .filter(|email| !email.is_empty())
                    .collect();
                let note = text_of(&buffer);
                let mut params = json!({ "name": called, "emails": emails });
                if is_new {
                    params["book_id"] = json!(books[book.selected() as usize].id);
                    params["creation_id"] = json!(creation_id);
                    params["note"] = json!(note);
                } else {
                    params["book_id"] = before["book_id"].clone();
                    params["contact_id"] = before["id"].clone();
                    params["version"] = before["version"].clone();
                    // Only a changed note is sent: the server's own way of
                    // writing it stays otherwise.
                    if has_note && note != str_of(&before, "note").trim() {
                        params["note"] = json!(note);
                    }
                }
                let nameless = called.is_empty() && (is_new || !str_of(&before, "name").is_empty());
                let (w, done) = (w.clone(), done.clone());
                async move {
                    if nameless {
                        return Err(fill_in("views.name"));
                    }
                    if emails.is_empty() {
                        return Err(t("mobile.status.enterEmailFirst").to_string());
                    }
                    let method = if is_new {
                        "carddav.createContact"
                    } else {
                        "carddav.updateContact"
                    };
                    let saved = w.core.call(method, params).await?;
                    w.contact_written(&saved);
                    done();
                    Ok(())
                }
            },
        );
        forms::submit_on_shortcut(&dialog, &save);
        let (w, closing) = (self.clone(), dialog.downgrade());
        delete.connect_activated(move |_| {
            let (w, closing, old, then) = (w.clone(), closing.clone(), old.clone(), then.clone());
            glib::spawn_future_local(async move {
                let id = str_of(&old, "book_id");
                let from = book_name(&id, &str_of(&old, "book_name"), "");
                let body = if id == LOCAL {
                    t("common.cantBeUndone").to_string()
                } else {
                    tf(
                        "contacts.editorDeleteConfirm",
                        &[("name", &str_of(&old, "name")), ("book", &from)],
                    )
                };
                if !ask::confirm(
                    &w.front(),
                    t("contacts.editorDelete"),
                    &body,
                    t("buttons.delete"),
                    true,
                )
                .await
                {
                    return;
                }
                let params = json!({
                    "book_id": id,
                    "contact_id": old["id"],
                    "version": old["version"],
                });
                match w.core.call("carddav.deleteContact", params).await {
                    Ok(gone) => {
                        if let Some(dialog) = closing.upgrade() {
                            dialog.force_close();
                        }
                        w.contact_written(&gone);
                        then();
                    }
                    Err(err) => w.say(&because(t("notification.deleteFailed"), &err)),
                }
            });
        });
        dialog.present(Some(&self.front()));
        first.grab_focus();
    }

    /// A contact was written. The server may have taken it and then failed to
    /// be read again.
    fn contact_written(self: &Rc<Self>, answer: &Value) {
        if !str_of(answer, "sync_error").is_empty() {
            self.say(t("contacts.editorRefreshWarning"));
        }
        self.contacts_changed();
    }

    /// Add a contacts file to the address book on this computer.
    pub fn import_contacts(self: &Rc<Self>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let picked = ask::open_file(
                &w.window,
                t("contacts.addressBooksImport"),
                t("contacts.title"),
                &["vcf", "vcard"],
            )
            .await;
            let Some(path) = picked else { return };
            let read = async {
                let vcf = ask::read_text(&path).await?;
                let params = json!({ "vcf": vcf });
                w.core.call("carddav.importLocal", params).await
            };
            match read.await {
                Ok(done) => {
                    w.contacts_changed();
                    w.dav_changed();
                    w.say_in_front(&imported(&done));
                }
                Err(err) => w.say_in_front(&because(t("feeds.toast.importFailed"), &err)),
            }
        });
    }

    /// Save the address book on this computer as a file.
    pub fn export_contacts(self: &Rc<Self>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let vcf = match w.local_vcf().await {
                Ok(vcf) if vcf.is_empty() => {
                    return w.say_in_front(t("contacts.bookEmpty"));
                }
                Ok(vcf) => vcf,
                Err(err) => {
                    return w.say_in_front(&because(t("contacts.addressBooksExportFailed"), &err));
                }
            };
            let Some(path) =
                ask::save_as(&w.window, t("contacts.addressBooksExport"), "contacts.vcf").await
            else {
                return;
            };
            match ask::write_file(&path, vcf.into_bytes(), true).await {
                Ok(()) => w.say_in_front(t("contacts.addressBooksExported")),
                Err(err) => w.say_in_front(&because(t("contacts.addressBooksExportFailed"), &err)),
            }
        });
    }

    /// The whole book, which comes in pieces: the first names the copy the
    /// others are cut from.
    async fn local_vcf(&self) -> Result<String, String> {
        let mut vcf = String::new();
        let mut params = json!({ "offset": 0 });
        loop {
            let piece = self
                .core
                .call("carddav.exportLocal", params.clone())
                .await?;
            vcf.push_str(piece["vcf"].as_str().unwrap_or_default());
            let next = piece["next"].as_u64().unwrap_or(0);
            if next <= params["offset"].as_u64().unwrap_or(0) {
                return Ok(vcf);
            }
            params = json!({ "offset": next, "digest": piece["digest"] });
        }
    }
}

/// What came of an import, in a line.
fn imported(done: &Value) -> String {
    let count = |key: &str| done[key].as_u64().unwrap_or(0);
    let mut text = tf(
        "contacts.addressBooksImported",
        &[("count", &count("imported"))],
    );
    if count("skipped") > 0 {
        text.push(' ');
        text.push_str(&tf(
            "contacts.addressBooksImportSkipped",
            &[("count", &count("skipped"))],
        ));
    }
    if count("unreadable") > 0 {
        text.push(' ');
        text.push_str(&tf(
            "contacts.addressBooksImportUnreadable",
            &[("count", &count("unreadable"))],
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_books_in_use_are_offered() {
        let answer = json!({ "accounts": [
            { "username": "", "books": [{ "id": "local", "name": "Local", "enabled": true }] },
            { "username": "ann@example.org", "books": [
                { "id": "b1", "name": "Work", "enabled": true },
                { "id": "b2", "name": "Old", "enabled": false },
            ] },
        ] });
        let books = books_of(&answer);
        let names: Vec<&str> = books.iter().map(|book| book.name.as_str()).collect();
        assert_eq!(
            book_name("b3", "Book (ann@example.org)", "ann@example.org"),
            "Book (ann@example.org)"
        );
        assert_eq!(names, ["Local address book", "Work · ann@example.org"]);
        // A server's before this computer's, unless that one is shown.
        assert_eq!(usual_book(&books, ""), 1);
        assert_eq!(usual_book(&books, "local"), 0);
        assert_eq!(usual_book(&books[..1], ""), 0);
    }

    #[test]
    fn an_import_says_what_came_of_it() {
        assert_eq!(
            imported(&json!({ "imported": 1, "skipped": 0, "unreadable": 0 })),
            "Imported 1 contact."
        );
        assert_eq!(
            imported(&json!({ "imported": 3, "skipped": 2, "unreadable": 1 })),
            "Imported 3 contacts. Skipped, already saved or without an email address: 2. \
             Could not be read: 1."
        );
    }

    #[test]
    fn a_note_is_kept_by_address() {
        assert_eq!(
            note_key(" Ann@Example.org "),
            "contact_note:ann@example.org"
        );
    }
}
