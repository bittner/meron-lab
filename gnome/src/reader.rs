//! A mail conversation in the reading pane, as in Meron: the messages as chat
//! bubbles (the other side on the left, yours on the right), the actions Meron
//! keeps above a conversation, and a quick reply at the bottom.

use super::i18n::{because, plain, send_with, t, tf};
use super::lock::{Lock, Route, Secrecy};
use super::marks::Mark;
use super::stack::Stack;
use super::{Target, Window, label, scrolled, str_of};
use crate::attachments::Attached;
use crate::attachments::{Attachments, Drags, WeakAttachments, drop_area};
use crate::compose::{Draft, Opening};
use crate::core::Core;
use crate::drafts::{Keeper, Saved, Writing, Written};
use crate::floating;
use crate::fold::{self, Bodies, FoldBox};
use crate::hotkeys;
use crate::side::Side;
use crate::thread_search::{self, ThreadSearch};
use adw::prelude::*;
use base64::Engine;
use chrono::{Local, NaiveDate, TimeZone};
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webkit::prelude::*;

/// Where a mail's HTML is loaded from, so the `/media/<key>` addresses the
/// core gives its inline images point at the `meron-media` scheme, which
/// serves the attachment files.
pub const MAIL_BASE: &str = "meron-media://mail/";

thread_local! {
    /// Whether conversations show their details at the side.
    static DETAILS_OPEN: Cell<bool> = const { Cell::new(false) };
}

/// A bubble drawn in a conversation, by its message's id.
pub type Drawn = (String, glib::WeakRef<gtk::Box>);

/// How a conversation's bubbles show their messages: the text the core reads
/// out of them, or each message's original formatting.
type ShowFormatted = Rc<dyn Fn(bool)>;

/// Draws the details panel again, when it is open.
type Redraw = Rc<dyn Fn()>;

/// Where a mail thread lives. Its id is "account#folder#t.<key>", the key in
/// URL-safe base64, as the desktop app's bridge reads it. A message without
/// a Message-ID is a thread of its own: "account#folder#<uid>", its key
/// "uid:<uid>".
#[derive(Clone)]
pub struct MailThread {
    pub account: String,
    pub folder: String,
    pub key: String,
}

impl MailThread {
    pub fn parse(thread_id: &str) -> Option<MailThread> {
        let first = thread_id.find('#')?;
        let last = thread_id.rfind('#')?;
        if last <= first {
            return None;
        }
        let end = &thread_id[last + 1..];
        let key = match end.strip_prefix("t.") {
            Some(encoded) => {
                let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded);
                String::from_utf8(key.ok()?).ok()?
            }
            None => format!("uid:{}", end.parse::<u32>().ok()?),
        };
        Some(MailThread {
            account: thread_id[..first].to_string(),
            folder: thread_id[first + 1..last].to_string(),
            key,
        })
    }

    pub fn thread_id(&self) -> String {
        let end = match self.key.strip_prefix("uid:") {
            Some(uid) => uid.to_string(),
            None => {
                let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&self.key);
                format!("t.{key}")
            }
        };
        format!("{}#{}#{end}", self.account, self.folder)
    }

    /// The same conversation in another folder of its account.
    pub fn in_folder(&self, folder: &str) -> MailThread {
        MailThread {
            folder: folder.to_string(),
            ..self.clone()
        }
    }

    /// Whether `other` is this conversation, seen from any folder. A UID tells
    /// a message in its own folder only.
    pub fn is_same(&self, other: &MailThread) -> bool {
        self.account == other.account
            && self.key == other.key
            && (self.folder == other.folder || !self.key.starts_with("uid:"))
    }

    /// The parameters every thread call takes.
    pub fn params(&self) -> Value {
        json!({ "account": self.account, "folder": self.folder, "thread_key": self.key })
    }
}

pub fn with(mut params: Value, extra: Value) -> Value {
    if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
        params.extend(extra.clone());
    }
    params
}

impl Window {
    pub fn open_mail(self: Rc<Self>, mut thread: Value, target: Target, opened: u64) {
        let thread_id = str_of(&thread, "thread_id");
        let subject = str_of(&thread, "subject");
        let Some(ids) = MailThread::parse(&thread_id) else {
            let status = adw::StatusPage::builder()
                .icon_name("meron-mail-read-symbolic")
                .title(&subject)
                .description(t("gnome.reader.unsupported"))
                .build();
            self.show(
                &thread_id,
                &status,
                &subject,
                "meron-mail-read-symbolic",
                target,
            );
            return;
        };
        glib::spawn_future_local(async move {
            let in_drafts = |thread: &Value| {
                str_of(thread, "folder_role") == "drafts" && ids.account != "local"
            };
            if in_drafts(&thread) {
                // One being saved right now is read once it is in.
                self.saves_settled().await;
            }
            let params = with(ids.params(), json!({ "thread_id": thread_id, "limit": 50 }));
            let since = self.board.marks.now();
            let messages = match self.core.call("messages.thread", params).await {
                Ok(result) => result["messages"].as_array().cloned().unwrap_or_default(),
                Err(err) => {
                    self.toasts.add_toast(adw::Toast::new(&err));
                    return;
                }
            };
            // A draft shows until it is gone: come back after all, it would be
            // taken for one being written elsewhere.
            let (mut drafts, mut others): (Vec<_>, Vec<_>) =
                messages.into_iter().partition(is_draft);
            self.board.marks.drop_removed(&mut others, since);
            others.append(&mut drafts);
            others.sort_by_key(|message| message["date"].as_i64().unwrap_or(0));
            let messages = others;
            if !self.still_wanted(&thread_id, target, opened) {
                return;
            }
            fill_in(&mut thread, &ids.folder, &messages);
            // A draft of a new message opens in the editor, as in Meron; one
            // answering a conversation is shown in it, to edit from there.
            if in_drafts(&thread)
                && messages.iter().all(is_draft)
                && let Some(draft) = messages
                    .last()
                    .filter(|draft| str_of(draft, "references").trim().is_empty())
            {
                let wanted = || self.still_wanted(&thread_id, target, opened);
                let edited = self.edit_draft(&ids, draft, wanted).await;
                // Another may have been picked while its files were copied.
                let still = self.still_wanted(&thread_id, target, opened);
                if edited && self.open_thread_id.borrow().as_deref() == Some(&*thread_id) {
                    self.drop_pick();
                }
                if edited || !still {
                    return;
                }
            }
            let starred = thread["starred"].as_bool().unwrap_or(false);
            let place = Place::of(&thread, &ids);
            let view = self
                .clone()
                .conversation(&ids, &thread_id, &subject, &messages, starred, place);
            self.show(
                &thread_id,
                &view,
                &subject,
                "meron-mail-read-symbolic",
                target,
            );

            // Opening a conversation reads it, as in Gmail: at once, or once
            // it was looked at for as long as Preferences says.
            if thread["unread_count"].as_u64().unwrap_or(0) > 0
                && let Some(seconds) = self.prefs.read_after()
                && looked_at(view, seconds).await
                && let Err(err) = self.try_mark(&thread, Mark::Read(true)).await
                // Nobody asked for it: without a connection, it can be read.
                && !crate::i18n::is_unreachable(&err)
            {
                self.say(&plain(&err));
            }
        });
    }

    /// The whole conversation, for a window of its own.
    pub fn conversation_page(
        self: &Rc<Self>,
        ids: &MailThread,
        subject: &str,
        messages: &[Value],
        starred: bool,
        place: Place,
    ) -> gtk::Box {
        self.clone()
            .conversation(ids, &ids.thread_id(), subject, messages, starred, place)
    }

    /// The whole conversation: its header, the bubbles, the quick reply.
    fn conversation(
        self: Rc<Self>,
        ids: &MailThread,
        thread_id: &str,
        subject: &str,
        messages: &[Value],
        starred: bool,
        place: Place,
    ) -> gtk::Box {
        let (reply, _) = self.answer_conversation(&ids.account, messages, subject);
        let received = messages
            .iter()
            .find(|message| !message["outgoing"].as_bool().unwrap_or(false));
        // Whose picture the header shows.
        let address = match received {
            Some(message) => str_of(message, "from_addr"),
            None => crate::compose::split_addresses(&reply.to)
                .first()
                .map(|entry| crate::compose::bare_address(entry))
                .unwrap_or_default(),
        };
        let other = received.map(sender_name).unwrap_or_else(|| {
            reply
                .to
                .split('<')
                .next()
                .unwrap_or_default()
                .trim()
                .to_string()
        });

        let bubbles = gtk::Box::new(gtk::Orientation::Vertical, 8);
        // The view the bubbles scroll in, and what their bodies share there:
        // where the conversation stays, and the floating "Show less" (see
        // fold).
        let column = gtk::Box::new(gtk::Orientation::Vertical, 14);
        // Room at the top for the actions floating there (see below).
        column.set_margin_top(floating::TOOLBAR_COVER + 14);
        let room = conversation_column(&column);
        room.add_css_class("under-toolbar");
        let scroll = scrolled(&room);
        let (bodies, conversation) = Bodies::new(&scroll, true);
        let search = ThreadSearch::new(&bodies);
        // The bubbles drawn now, by message, for the details' way back.
        let rows: Rc<RefCell<Vec<Drawn>>> = Rc::default();
        // Grows by the replies sent from here, shown before the server has
        // the Sent copy.
        let messages = Rc::new(RefCell::new(messages.to_vec()));
        let shows_formatted = Rc::new(Cell::new(false));
        // Meron's other layout: each message as wide as the conversation, the
        // read ones but the newest closed to a line.
        let stack: Rc<RefCell<Option<Rc<Stack>>>> = Rc::default();
        let fill: ShowFormatted = {
            let stack = stack.clone();
            let (w, bubbles, messages) = (self.clone(), bubbles.clone(), messages.clone());
            let shows_formatted = shows_formatted.clone();
            let (bodies, search, rows) = (bodies.clone(), search.clone(), rows.clone());
            let (ids, thread_id) = (ids.clone(), thread_id.to_string());
            Rc::new(move |formatted| {
                shows_formatted.set(formatted);
                while let Some(child) = bubbles.first_child() {
                    bubbles.remove(&child);
                }
                search.clear();
                rows.borrow_mut().clear();
                // Another layout may have been chosen since.
                if w.prefs.stacks() != stack.borrow().is_some() {
                    let new = || Rc::new(Stack::new(&messages.borrow()));
                    stack.replace(w.prefs.stacks().then(new));
                }
                let stack = stack.borrow().clone();
                if let Some(stack) = &stack {
                    stack.arrived(&messages.borrow());
                }
                let mut day: Option<NaiveDate> = None;
                // A feed's items all come from the feed.
                let several = stack.is_none()
                    && !w
                        .account(&ids.account)
                        .is_some_and(|account| super::is_feeds(&account))
                    && several_wrote(&messages.borrow());
                // Who wrote the bubble above, on the same day.
                let mut above: Option<(String, String)> = None;
                for message in messages.borrow().iter() {
                    let date = message["date"].as_i64().unwrap_or(0);
                    let this_day = Local
                        .timestamp_opt(date, 0)
                        .single()
                        .map(|when| when.date_naive());
                    // Stacked, each message has its date.
                    if stack.is_none() && this_day != day {
                        if let Some(this_day) = this_day {
                            let separator = label(
                                &super::i18n::date(this_day, "%A, %-d %B"),
                                &["caption-heading", "dim-label"],
                            );
                            separator.set_xalign(0.5);
                            separator.add_css_class("day-separator");
                            bubbles.append(&separator);
                        }
                        day = this_day;
                        above = None;
                    }
                    let edit = (is_draft(message) && ids.account != "local").then(|| {
                        let (w, of, thread_id) = (w.clone(), ids.clone(), thread_id.clone());
                        let id = str_of(message, "message_id");
                        Rc::new(move || w.clone().edit_shown_draft(&of, &thread_id, &id))
                            as Rc<dyn Fn()>
                    });
                    let drawn = Rc::downgrade(&rows);
                    let among = Among {
                        reveal: Some(Rc::new(move |id, shown| {
                            if let Some(rows) = drawn.upgrade() {
                                let rows = rows.borrow().clone();
                                reveal_row(&rows, id, shown);
                            }
                        })),
                        ids: Some(ids.clone()),
                        messages: Rc::downgrade(&messages),
                        edit,
                        ..Among::default()
                    };
                    let row = w.bubble(message, formatted, &bodies, &search, among);
                    match &stack {
                        Some(stack) => {
                            bubbles.append(&stack.place(message, &row));
                            // Opened or closed, it does so where it is.
                            let bodies = Rc::downgrade(&bodies);
                            row.connect_visible_notify(move |_| {
                                if let Some(bodies) = bodies.upgrade() {
                                    bodies.hold();
                                }
                            });
                        }
                        None => {
                            let writer = other_writer(message);
                            if several && writer.is_some() {
                                row.prepend(&w.writer_picture(message, writer != above));
                            }
                            above = writer;
                            bubbles.append(&Side::new(&row, message["outgoing"] == true));
                        }
                    }
                    rows.borrow_mut()
                        .push((str_of(message, "id"), row.downgrade()));
                }
                bodies.drawn(&rows.borrow());
                // Searched again, in what is drawn now.
                search.run();
            })
        };
        let formatted_first = self.shows_formatting(&ids.account);
        fill(formatted_first);
        if let Some(id) = fold::opens_at(&messages.borrow()) {
            bodies.start_at(id, &rows.borrow());
        }
        // Run as messages were added or changed: what else shows them.
        let changed: Rc<RefCell<Vec<Redraw>>> = Rc::default();
        // Read again as the core finds more of it, or more arrives; and as
        // the keys change, which whom a message can be trusted to be from
        // depends on.
        let watch: Rc<dyn Fn()> = {
            let (w, fill, messages) = (
                Rc::downgrade(&self),
                Rc::downgrade(&fill),
                Rc::downgrade(&messages),
            );
            let (bodies, rows) = (Rc::downgrade(&bodies), Rc::downgrade(&rows));
            let (changed, shows_formatted) = (Rc::downgrade(&changed), shows_formatted.clone());
            let arrivals = Rc::new(crate::refresh::Arrivals::new(
                w.clone(),
                ids,
                messages.clone(),
                bodies.clone(),
                rows.clone(),
            ));
            let params = with(ids.params(), json!({ "thread_id": thread_id, "limit": 50 }));
            // Changes come in bursts, and one read may overtake another.
            let (queued, asked) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(0u64)));
            // Those being deleted: one refused is shown again, a draft too.
            let held: Rc<RefCell<Vec<Value>>> = Rc::default();
            Rc::new(move || {
                let held = held.clone();
                if queued.replace(true) {
                    return;
                }
                let (w, fill, messages) = (w.clone(), fill.clone(), messages.clone());
                let (bodies, rows, changed) = (bodies.clone(), rows.clone(), changed.clone());
                let (params, shows_formatted) = (params.clone(), shows_formatted.clone());
                let (queued, asked) = (queued.clone(), asked.clone());
                let arrivals = arrivals.clone();
                glib::spawn_future_local(async move {
                    glib::timeout_future(std::time::Duration::from_millis(300)).await;
                    queued.set(false);
                    let Some(w) = w.upgrade() else { return };
                    let this = asked.get() + 1;
                    asked.set(this);
                    let since = w.board.marks.now();
                    let Ok(read) = w.core.call("messages.thread", params).await else {
                        return;
                    };
                    let (Some(fill), Some(messages)) = (fill.upgrade(), messages.upgrade()) else {
                        return;
                    };
                    if asked.get() != this {
                        return;
                    }
                    let more = !str_of(&read, "next_cursor").is_empty();
                    let mut read = read["messages"].as_array().cloned().unwrap_or_default();
                    w.board.marks.drop_removed(&mut read, since);
                    let before = messages.borrow().clone();
                    let mut stay = before.clone();
                    w.board.marks.drop_removed(&mut stay, since);
                    let removed = stay.len() < before.len();
                    let mut held = held.borrow_mut();
                    held.extend(before.into_iter().filter(|one| !stay.contains(one)));
                    let back = w.board.marks.take_refused(&mut held);
                    drop(held);
                    let removed = removed || !back.is_empty();
                    stay.extend(back);
                    let (merged, differs) = crate::refresh::merge(&stay, read, more);
                    let differs = differs || removed;
                    let arrived = crate::refresh::arrived(&messages.borrow(), &merged);
                    let newest = |all: &[Value]| all.last().map(|one| str_of(one, "id"));
                    let follows = newest(&messages.borrow()) != newest(&merged);
                    messages.replace(merged);
                    arrivals.read_once_seen(arrived);
                    if !differs {
                        return;
                    }
                    let (Some(bodies), Some(rows)) = (bodies.upgrade(), rows.upgrade()) else {
                        return;
                    };
                    // Seen to its end, the conversation goes on to what came.
                    if follows && bodies.follows_end() {
                        bodies.go_to_end();
                    }
                    let place = bodies.place(&rows.borrow());
                    fill(shows_formatted.get());
                    if let Some((id, y)) = place
                        && let Some((_, row)) = rows.borrow().iter().find(|(of, _)| *of == id)
                        && let Some(row) = row.upgrade()
                    {
                        bodies.keep_place(&row, y);
                    }
                    if let Some(changed) = changed.upgrade() {
                        changed.borrow().iter().for_each(|redraw| redraw());
                    }
                });
            })
        };
        self.watch_keys(&watch);
        self.watch_mail(&ids.account, &watch);
        let relaid: Rc<dyn Fn()> = {
            let (fill, shows_formatted) = (Rc::downgrade(&fill), shows_formatted.clone());
            let (bodies, rows) = (Rc::downgrade(&bodies), Rc::downgrade(&rows));
            Rc::new(move || {
                let (Some(fill), Some(bodies), Some(rows)) =
                    (fill.upgrade(), bodies.upgrade(), rows.upgrade())
                else {
                    return;
                };
                let place = bodies.place(&rows.borrow());
                fill(shows_formatted.get());
                if let Some((id, y)) = place
                    && let Some((_, row)) = rows.borrow().iter().find(|(of, _)| *of == id)
                    && let Some(row) = row.upgrade()
                {
                    // The one being read stays open, where it was.
                    row.set_visible(true);
                    bodies.keep_place(&row, y);
                }
            })
        };
        self.layout_watches.add(&relaid);
        let kept = changed.clone();
        bubbles.connect_destroy(move |_| {
            let _ = (&watch, &relaid, &kept);
        });
        // Only offered when a message has formatting of its own.
        let formatting = messages
            .borrow()
            .iter()
            .any(|message| !str_of(message, "body_html").is_empty())
            .then(|| fill.clone());
        let (header, actions, more) = self.clone().conversation_header(
            ids,
            thread_id,
            subject,
            &messages,
            starred,
            (&other, &address),
            place,
            formatting,
            stack,
            &changed,
        );
        column.append(&header);
        column.append(&bubbles);
        // Room at the end, as tall as the reply floating over it, so the
        // last message can scroll up clear of it.
        let end = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&end);

        // The quick reply is as wide as the conversation above it.
        let sent = {
            let (fill, messages) = (fill.clone(), messages.clone());
            let (changed, bodies) = (changed.clone(), Rc::downgrade(&bodies));
            Rc::new(move |message: Value| {
                messages.borrow_mut().push(message);
                fill(shows_formatted.get());
                // Shown, wherever the conversation was scrolled to.
                if let Some(bodies) = bodies.upgrade() {
                    bodies.go_to_end();
                }
                changed.borrow().iter().for_each(|redraw| redraw());
            })
        };
        // As in Meron, Local Folders have no box: they send nothing
        // themselves, so an answer is written in the full editor.
        let reply = (ids.account != "local")
            .then(|| self.reply_box(&ids.account, subject, &messages, &changed, sent))
            .map(|(place, action, files)| {
                conversation.insert_action_group("reply", Some(&action));
                (place, files)
            });
        let (reply, reply_files) = reply.unzip();
        // The box, or the buttons in its place. With neither, the box comes
        // when it is asked for by its key.
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let choice = self.prefs.footer();
        if let Some(reply) = &reply {
            footer.append(reply);
        }
        if choice == "actions" {
            let bar = action_bar(&actions, &more);
            footer.append(&bar);
            if let Some(reply) = &reply {
                reply.connect_visible_notify(move |reply| bar.set_visible(!reply.is_visible()));
            }
        }
        let width = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        width.add_widget(&column);
        width.add_widget(&footer);

        actions.prepend(&self.close_button());
        // The details, in a panel at the side, as in Meron.
        let details = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-right-symbolic")
            .tooltip_text(t("chat.conversationDetails").to_string())
            .build();
        details.set_widget_name(hotkeys::DETAILS);
        details.add_css_class("flat");
        details.add_css_class("circular");
        more.prepend(&details);
        more.prepend(&thread_search::search_field(&search));
        floating::toolbar(&conversation, &actions, &more);
        floating::footer(&conversation, &scroll, &footer, &end);
        if let Some(files) = reply_files {
            drop_area(&conversation, Drags::FromOutside, &self.toasts, files);
        }
        // The box itself, not the veil around it, which still shows through.
        bodies.set_covers(floating::TOOLBAR_COVER, &footer);

        let side = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .width_request(300)
            .build();
        side.add_css_class("details-side");
        // As wide as it asks for; the conversation takes the rest.
        side.set_hexpand(false);
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideLeft)
            .hexpand(false)
            .child(&side)
            .build();
        let actions = {
            let (bodies, rows) = (Rc::downgrade(&bodies), rows.clone());
            let (saver, keeper, teller) = (self.clone(), self.clone(), self.clone());
            crate::details::Actions {
                show: Rc::new(move |id: &str| {
                    let row = rows
                        .borrow()
                        .iter()
                        .find(|(shown, _)| shown == id)
                        .and_then(|(_, row)| row.upgrade());
                    if let (Some(row), Some(bodies)) = (row, bodies.upgrade()) {
                        if !row.is_visible() {
                            // Closed to a line: opened, then shown.
                            row.set_visible(true);
                            let shown = row.clone();
                            return fold::after_layout(&row, move || {
                                bodies.show_at(shown.upcast_ref(), 0.0, 48.0);
                            });
                        }
                        bodies.show_at(row.upcast_ref(), 0.0, 48.0);
                    }
                }),
                save: Rc::new(move |key: &str, name: &str| saver.save_attachment(key, name)),
                file: Rc::new(move |key: &str| {
                    let (core, key) = (keeper.core.clone(), key.to_string());
                    Box::pin(async move { core.fetch_media(&key).await.ok() })
                }),
                look: {
                    let (w, messages) = (self.clone(), messages.clone());
                    Rc::new(move |key: &str| {
                        let messages = messages.borrow().clone();
                        w.show_attached(&messages, key);
                    })
                },
                tell: Rc::new(move |text: &str| teller.say(text)),
                contact: {
                    let w = self.clone();
                    Rc::new(move |address: &str| w.show_contact(address))
                },
                write: {
                    let w = self.clone();
                    Rc::new(move |name: &str, address: &str| {
                        w.compose(Draft::to(&crate::compose::named_address(name, address)));
                    })
                },
                messages_with: {
                    let w = self.clone();
                    Rc::new(move |address: &str| w.messages_with(address))
                },
            }
        };
        // One's own address, from the account the conversation is in.
        let own: Vec<String> = self
            .accounts
            .borrow()
            .iter()
            .filter(|account| str_of(account, "id") == ids.account)
            .map(|account| str_of(account, "email"))
            .collect();
        // Drawn as it opens, and as the messages change while it is open, from
        // the messages as they are then.
        let redraw: Redraw = {
            let (shown, open) = (side.downgrade(), details.downgrade());
            let subject_text = subject.to_string();
            Rc::new(move || {
                let (Some(shown), Some(open)) = (shown.upgrade(), open.upgrade()) else {
                    return;
                };
                if open.is_active() {
                    shown.set_child(Some(&crate::details::panel(
                        &subject_text,
                        &messages.borrow(),
                        &own,
                        &actions,
                    )));
                }
            })
        };
        changed.borrow_mut().push(redraw.clone());
        let sliding = revealer.clone();
        details.connect_toggled(move |details| {
            DETAILS_OPEN.set(details.is_active());
            redraw();
            sliding.set_reveal_child(details.is_active());
        });
        // Open as it was in the last conversation, as in Meron.
        revealer.set_transition_duration(0);
        details.set_active(DETAILS_OPEN.get());
        revealer.set_transition_duration(250);
        conversation.set_hexpand(true);
        let page = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        // The account's background, still behind the scrolling messages.
        match self.wallpaper(&ids.account) {
            Some(picture) => {
                let behind = gtk::Overlay::builder()
                    .child(&picture)
                    .hexpand(true)
                    .build();
                behind.add_overlay(&conversation);
                behind.set_measure_overlay(&conversation, true);
                page.append(&behind);
            }
            None => page.append(&conversation),
        }
        page.append(&revealer);
        page
    }

    /// A reply to a conversation as it is now, and whom Reply All would add.
    fn answer_conversation(
        &self,
        account: &str,
        messages: &[Value],
        subject: &str,
    ) -> (Draft, Vec<String>) {
        // A reply shown before its copy came says nothing of whom to answer.
        let known: Vec<Value> = messages
            .iter()
            .filter(|message| !fold::is_stand_in(&str_of(message, "id")))
            .cloned()
            .collect();
        let mut draft = Draft::reply(account, &known, subject);
        if self.prefs.quotes() {
            draft.quote = crate::compose::reply_quote(&known);
        }
        draft.from = self.alias_answering(account, messages);
        (draft, crate::compose::reply_all_extras(&known))
    }

    /// The address of `account` an answer to `messages` goes out from.
    pub fn alias_answering(&self, account: &str, messages: &[Value]) -> String {
        self.account(account)
            .map(|account| crate::compose::answering_alias(&account, messages))
            .unwrap_or_default()
    }

    /// The quick reply's place, the action by which a message's menu has it
    /// answer that message rather than the conversation, and what gives its
    /// attachments while it is shown.
    fn reply_box(
        self: &Rc<Self>,
        account: &str,
        subject: &str,
        messages: &Rc<RefCell<Vec<Value>>>,
        changed: &RefCell<Vec<Redraw>>,
        sent: Rc<dyn Fn(Value)>,
    ) -> (
        gtk::Box,
        gio::SimpleActionGroup,
        impl Fn() -> Option<Attachments> + 'static,
    ) {
        let place = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let replying = {
            let (w, place) = (Rc::downgrade(self), place.downgrade());
            let (account, subject) = (account.to_string(), subject.to_string());
            let now = {
                let (w, messages) = (w.clone(), Rc::downgrade(messages));
                let (account, subject) = (account.clone(), subject.clone());
                move || {
                    let (w, messages) = (w.upgrade()?, messages.upgrade()?);
                    let messages = messages.borrow();
                    Some(w.answer_conversation(&account, &messages, &subject))
                }
            };
            Rc::new(ReplyBox {
                place: place.clone(),
                take: RefCell::default(),
                files: RefCell::default(),
                chosen: RefCell::default(),
                answers: RefCell::default(),
                now: Box::new(now),
                make: Box::new(move |this, chosen, begun| {
                    let (Some(w), Some(place)) = (w.upgrade(), place.upgrade()) else {
                        return;
                    };
                    let answers = match chosen {
                        Some(_) => None,
                        None => (this.now)(),
                    };
                    this.answers.replace(answers.clone());
                    let (mut draft, extras) = match (chosen, answers) {
                        (Some(message), _) => w.answer_to(&account, message, &subject),
                        (None, Some(answers)) => answers,
                        (None, None) => return,
                    };
                    // Locked for what it answered before, or by hand: it says
                    // so until the keys have been looked at again.
                    draft.secrecy.on |= begun.locked;
                    place.set_visible(
                        chosen.is_some()
                            || !begun.is_blank()
                            || !matches!(w.prefs.footer(), "actions" | "none"),
                    );
                    let card = w.quick_reply(&draft, extras, begun, chosen, this, sent.clone());
                    while let Some(old) = place.first_child() {
                        place.remove(&old);
                    }
                    place.append(&card);
                }),
            })
        };
        (replying.make)(&replying, None, Begun::default());
        let following = Rc::downgrade(&replying);
        changed.borrow_mut().push(Rc::new(move || {
            if let Some(replying) = following.upgrade() {
                replying.catch_up();
            }
        }));

        let answering = Rc::downgrade(&replying);
        let files = move || {
            let replying = answering.upgrade()?;
            // Not to one the user doesn't see.
            replying
                .place
                .upgrade()
                .filter(|place| place.is_visible())?;
            let files = replying.files.borrow();
            files.as_ref().and_then(WeakAttachments::upgrade)
        };

        let action = gio::SimpleAction::new("choose", Some(glib::VariantTy::STRING));
        let (messages, at) = (Rc::downgrade(messages), place.downgrade());
        action.connect_activate(move |_, id| {
            let id = id.and_then(|id| id.get::<String>()).unwrap_or_default();
            let chosen = messages.upgrade().and_then(|messages| {
                let messages = messages.borrow();
                let mut all = messages.iter();
                all.find(|one| str_of(one, "id") == id).cloned()
            });
            if let (Some(chosen), Some(place)) = (chosen, at.upgrade())
                && replying.answer(Some(&chosen))
                && let Some(text) = hotkeys::named(place.upcast_ref(), hotkeys::QUICK_REPLY)
            {
                // After the menu, which gives the focus back as it closes.
                glib::idle_add_local_once(move || {
                    text.grab_focus();
                });
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&action);
        (place, group, files)
    }

    /// A reply to one message of a conversation, quoting it whatever the
    /// setting says, and whom Reply All would add.
    fn answer_to(&self, account: &str, message: &Value, subject: &str) -> (Draft, Vec<String>) {
        let messages = std::slice::from_ref(message);
        let mut draft = Draft::reply(account, messages, subject);
        draft.quote = crate::compose::reply_quote(&[crate::compose::without_quoted_tail(message)]);
        draft.from = self
            .account(account)
            .map(|account| crate::compose::answering_alias(&account, messages))
            .unwrap_or_default();
        (draft, crate::compose::reply_all_extras(messages))
    }

    /// Subject, who takes part, and Meron's conversation actions: archive,
    /// delete, add to Tasks, star, and more.
    /// Returns the header to scroll with the conversation, and the actions to
    /// float over it: archive to star at the start, more at the end.
    #[allow(clippy::too_many_arguments)]
    fn conversation_header(
        self: Rc<Self>,
        ids: &MailThread,
        thread_id: &str,
        subject: &str,
        conversation: &Rc<RefCell<Vec<Value>>>,
        starred: bool,
        (other, address): (&str, &str),
        place: Place,
        formatting: Option<ShowFormatted>,
        stack: Rc<RefCell<Option<Rc<Stack>>>>,
        changed: &RefCell<Vec<Redraw>>,
    ) -> (gtk::Box, gtk::Box, gtk::Box) {
        let messages = conversation.borrow();
        let messages = messages.as_slice();
        // The messages as they are by then, with replies sent from here.
        let as_shown = {
            let shown = Rc::downgrade(conversation);
            move || {
                let shown = shown.upgrade();
                shown.map(|all| all.borrow().clone()).unwrap_or_default()
            }
        };
        let title = gtk::Label::builder()
            .label(subject)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["title-3"])
            .build();
        let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
        names.set_valign(gtk::Align::Center);
        names.set_hexpand(true);
        names.append(&title);
        let summary = label(&taking_part(messages), &["caption", "dim-label"]);
        names.append(&summary);
        let (summary, as_changed) = (summary.downgrade(), as_shown.clone());
        changed.borrow_mut().push(Rc::new(move || {
            if let Some(summary) = summary.upgrade() {
                summary.set_label(&taking_part(&as_changed()));
            }
        }));
        let tags = self.tag_line(&ids.account, crate::mail_actions::tags_on(messages));
        names.append(&tags.shown);

        // What can be done, each as a button: those pinned stand at the top,
        // the rest are in the menu.
        let mut tools: Vec<(&str, gtk::Button)> = Vec::new();
        if place.archivable {
            let archive = round_button("folder-symbolic", t("notification.actionArchive"));
            archive.set_widget_name(hotkeys::ARCHIVE);
            let (w, params, of) = (self.clone(), ids.params(), ids.clone());
            archive.connect_clicked(move |button| {
                w.clone().remove_thread(
                    &of,
                    button,
                    "messages.archive",
                    params.clone(),
                    t("notification.archivedTitle"),
                )
            });
            tools.push(("archive", archive));
        }
        if place.spammable {
            let spam = round_button("mail-mark-junk-symbolic", t("threads.actions.markAsSpam"));
            let (w, thread) = (
                self.clone(),
                json!({ "thread_id": thread_id, "account_id": ids.account }),
            );
            spam.connect_clicked(move |button| w.mark_spam(&thread, Some(button.clone().upcast())));
            tools.push(("spam", spam));
        }
        let delete = round_button(
            "user-trash-symbolic",
            if place.delete_is_final {
                t("threads.actions.deleteForever")
            } else {
                t("buttons.delete")
            },
        );
        delete.set_widget_name(hotkeys::DELETE);
        let (w, params, of) = (self.clone(), ids.params(), ids.clone());
        delete.connect_clicked(move |button| {
            // The window it is in, which may be one of its own.
            let over = button.clone();
            if !place.delete_is_final {
                w.clone().remove_thread(
                    &of,
                    button,
                    "messages.delete",
                    params.clone(),
                    t("mail.toast.threadMovedToTrash"),
                );
                return;
            }
            // As in Meron: what can't be undone is asked about first.
            let ask = adw::AlertDialog::new(
                Some(t("threads.actions.deleteForever")),
                Some(t("chat.deleteConversationForeverText")),
            );
            ask.add_responses(&[
                ("cancel", t("buttons.cancel")),
                ("delete", t("buttons.delete")),
            ]);
            ask.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            ask.set_close_response("cancel");
            let (asker, params, button, of) =
                (w.clone(), params.clone(), button.clone(), of.clone());
            ask.connect_response(None, move |_, response| {
                if response == "delete" {
                    asker.clone().remove_thread(
                        &of,
                        &button,
                        "messages.delete",
                        params.clone(),
                        t("chat.messageDeleted"),
                    );
                }
            });
            ask.present(Some(&over));
        });
        tools.push(("delete", delete));

        // Adding to Tasks is real: the task links back to this conversation.
        let task = round_button("checkbox-checked-symbolic", t("tasks.addFromMessage"));
        if self.prefs.tasks() {
            self.follow_task(&task, subject, &ids.account, thread_id);
            tools.push(("tasks", task));
        }

        let star = gtk::ToggleButton::builder()
            .icon_name(if starred {
                "starred-symbolic"
            } else {
                "non-starred-symbolic"
            })
            .tooltip_text(if starred {
                t("chat.unstar")
            } else {
                t("chat.star")
            })
            .active(starred)
            .build();
        star.set_widget_name(hotkeys::STAR);
        star.add_css_class("flat");
        star.add_css_class("circular");
        if starred {
            star.add_css_class("star");
        }
        let w = self.clone();
        let row = json!({
            "thread_id": thread_id,
            "account_id": ids.account,
            "folder_id": ids.folder,
            "folder_role": messages
                .iter()
                .find(|message| str_of(message, "folder_id") == ids.folder)
                .map(|message| message["folder_role"].clone()),
        });
        let of = row.clone();
        // Set back, it asks for nothing.
        let undoing = Rc::new(Cell::new(false));
        // As the server has it, and how many times it is asked for another.
        let kept = Rc::new((Cell::new(starred), Cell::new(0u32)));
        star.connect_toggled(move |star| {
            let on = star.is_active();
            star.set_icon_name(if on {
                "starred-symbolic"
            } else {
                "non-starred-symbolic"
            });
            star.set_tooltip_text(Some(if on { t("chat.unstar") } else { t("chat.star") }));
            if on {
                star.add_css_class("star");
            } else {
                star.remove_css_class("star");
            }
            let w = w.clone();
            if undoing.get() {
                return;
            }
            let (of, star, undoing) = (of.clone(), star.downgrade(), undoing.clone());
            let kept = kept.clone();
            glib::spawn_future_local(async move {
                let (stored, asked) = &*kept;
                asked.set(asked.get() + 1);
                if w.mark(&of, Mark::Star(on)).await {
                    stored.set(on);
                }
                asked.set(asked.get() - 1);
                if let Some(star) = star.upgrade()
                    && asked.get() == 0
                {
                    undoing.set(true);
                    star.set_active(stored.get());
                    undoing.set(false);
                }
            });
        });
        tools.push(("star", star.upcast()));

        let print = round_button("document-print-symbolic", t("chat.actions.print"));
        let (w, all) = (self.clone(), as_shown.clone());
        print.connect_clicked(move |_| w.print_messages(&all()));
        tools.push(("print", print));
        let save = round_button("document-save-symbolic", t("chat.actions.saveAsEml"));
        let (w, all) = (self.clone(), as_shown.clone());
        save.connect_clicked(move |_| w.save_messages(&all()));
        if self.core.offers("messages.saveRaw") {
            tools.push(("saveEml", save));
        }
        let window = round_button("window-new-symbolic", t("threads.actions.openInNewWindow"));
        let (w, of, name) = (self.clone(), ids.clone(), subject.to_string());
        window.connect_clicked(move |_| w.open_in_window(&of, &name, starred, place));
        tools.push(("openInNewWindow", window));
        // Local folders get no new mail to be told of.
        if ids.account != "local" && self.core.offers("mail.setMuted") {
            let muted = messages.iter().any(|message| message["muted"] == true);
            tools.push(("mute", self.mute_button(thread_id, muted)));
        }

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        actions.add_css_class(crate::palette::OFFERED);
        let pinned = self.prefs.toolbar();
        for id in &pinned {
            if let Some((_, button)) = tools.iter().find(|(of, _)| of == id) {
                actions.append(button);
            }
        }
        // Meron has this one in its menu alone; here it opens its own list.
        let mover = self.move_button(ids);
        let delete = tools.iter().find(|(id, _)| *id == "delete");
        actions.insert_child_after(
            &mover,
            delete
                .map(|(_, button)| button)
                .filter(|_| pinned.contains(&"delete"))
                .or(actions.last_child().and_downcast::<gtk::Button>().as_ref()),
        );
        tools.retain(|(id, _)| !pinned.contains(id));

        // More: replying in the full editor, and marking unread.
        let more_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        more_box.add_css_class(crate::palette::OFFERED);
        let more = gtk::MenuButton::builder()
            .icon_name("view-more-horizontal-symbolic")
            .tooltip_text(t("chat.moreActions"))
            .popover(
                &gtk::Popover::builder()
                    .child(&more_box)
                    .has_arrow(false)
                    .css_classes(["menu-list"])
                    .build(),
            )
            .build();
        // What is in the menu must not hold it: a closed conversation would
        // stay in memory with it.
        let close = |menu: &glib::WeakRef<gtk::MenuButton>| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
        };
        more.add_css_class("flat");
        more.add_css_class("circular");
        let item = |icon: &str, text: &str| {
            let button = gtk::Button::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name(icon)
                        .label(text)
                        .halign(gtk::Align::Start)
                        .build(),
                )
                .build();
            button.add_css_class("flat");
            more_box.append(&button);
            button
        };
        let reply_button = item("mail-reply-sender-symbolic", t("chat.actions.reply"));
        reply_button.set_widget_name(hotkeys::REPLY);
        // Each answers the messages there are by the time it is pressed.
        let answer = {
            let (w, all) = (self.clone(), as_shown.clone());
            let (account, subject) = (ids.account.clone(), subject.to_string());
            move || w.answer_conversation(&account, &all(), &subject)
        };
        let (w, menu, reply) = (self.clone(), more.downgrade(), answer.clone());
        reply_button.connect_clicked(move |_| {
            close(&menu);
            w.compose(reply().0);
        });
        let all_button = item("mail-reply-all-symbolic", t("chat.actions.replyAll"));
        all_button.set_widget_name(hotkeys::REPLY_ALL);
        let (w, menu) = (self.clone(), more.downgrade());
        all_button.connect_clicked(move |_| {
            close(&menu);
            let (reply, extras) = answer();
            w.compose(Draft {
                cc: crate::compose::cc_with(&reply.cc, &extras),
                ..reply
            });
        });
        // Only where it adds someone to the plain reply.
        let adds = |messages: &[Value]| !crate::compose::reply_all_extras(messages).is_empty();
        all_button.set_visible(adds(messages));
        let (shown, as_changed) = (all_button.downgrade(), as_shown.clone());
        changed.borrow_mut().push(Rc::new(move || {
            if let Some(shown) = shown.upgrade() {
                shown.set_visible(adds(&as_changed()));
            }
        }));
        let forward_button = item("mail-forward-symbolic", t("chat.actions.forward"));
        forward_button.set_widget_name(hotkeys::FORWARD);
        let (w, menu) = (self.clone(), more.downgrade());
        let (account, name) = (ids.account.clone(), subject.to_string());
        forward_button.connect_clicked(move |_| {
            close(&menu);
            w.forward(&account, &as_shown(), &name);
        });
        more_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        if let Some(show) = formatting {
            let toggle = gtk::ToggleButton::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name("text-x-generic-symbolic")
                        .label(t("settings.account.renderHtmlMessages"))
                        .halign(gtk::Align::Start)
                        .build(),
                )
                .build();
            toggle.set_widget_name(hotkeys::FORMATTING);
            toggle.add_css_class("flat");
            // As the account's conversations open.
            toggle.set_active(self.shows_formatting(&ids.account));
            toggle.connect_toggled(move |toggle| show(toggle.is_active()));
            more_box.append(&toggle);
        }
        {
            let all = item("view-list-symbolic", t("chat.expandAll"));
            let menu = more.downgrade();
            let opening = stack.clone();
            all.connect_clicked(move |_| {
                close(&menu);
                if let Some(stack) = &*opening.borrow() {
                    stack.show_all(stack.any_closed());
                }
            });
            more.popover().expect("popover set").connect_show(move |_| {
                let stack = stack.borrow().clone();
                let Some(stack) = stack.filter(|stack| stack.is_several()) else {
                    return all.set_visible(false);
                };
                all.set_visible(true);
                if let Some(look) = all.child().and_downcast::<adw::ButtonContent>() {
                    look.set_label(if stack.any_closed() {
                        t("chat.expandAll")
                    } else {
                        t("chat.collapseAll")
                    });
                }
            });
        }
        // Only while the conversation is in the tab that follows the list.
        let keep = item("tab-new-symbolic", t("chat.keepTabOpen"));
        let w = self.clone();
        let menu = more.downgrade();
        keep.connect_clicked(move |_| {
            close(&menu);
            w.keep_current();
        });
        let w = self.clone();
        let (shown, owner) = (keep.clone(), more.downgrade());
        more.popover().expect("popover set").connect_show(move |_| {
            if let Some(owner) = owner.upgrade() {
                shown.set_visible(w.in_current_tab(&owner));
            }
        });
        let unread = item("mail-unread-symbolic", t("threads.actions.markAsUnread"));
        unread.set_widget_name(hotkeys::UNREAD);
        let w = self.clone();
        let menu = more.downgrade();
        unread.connect_clicked(move |_| {
            close(&menu);
            w.mark_thread(&row, Mark::Read(false));
        });
        more_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        // Each with its icon.
        let mut others: Vec<crate::ask::Choice> = Vec::new();
        let (w, of) = (Rc::downgrade(&self), ids.clone());
        let run = Rc::new(move |run: &dyn Fn(&Rc<Window>, &MailThread)| {
            if let Some(w) = w.upgrade() {
                run(&w, &of);
            }
        });
        if ids.account != "local" {
            let (run, tags) = (run.clone(), tags.clone());
            others.push((
                "meron-tag-symbolic",
                t("tags.title"),
                Rc::new(move || run(&|w, ids| w.edit_tags(ids, &tags))),
            ));
        }
        if self.prefs.tasks() {
            let (run, title) = (run.clone(), subject.to_string());
            let thread = thread_id.to_string();
            others.push((
                "alarm-symbolic",
                t("tasks.remindMe"),
                Rc::new(move || run(&|w, ids| w.ask_to_remind(&title, &ids.account, &thread))),
            ));
        }
        for (icon, text, run) in others {
            let menu = more.downgrade();
            item(icon, text).connect_clicked(move |_| {
                if let Some(menu) = menu.upgrade() {
                    menu.popdown();
                }
                run();
            });
        }
        // What isn't pinned: its button stays out of sight among the pinned
        // ones, where its key finds it, and is pressed from here.
        for (_, own) in tools {
            own.set_visible(false);
            actions.append(&own);
            let (icon, text) = (
                own.icon_name().unwrap_or_default(),
                own.tooltip_text().unwrap_or_default(),
            );
            let entry = item(&icon, &text);
            let (menu, pressed) = (more.downgrade(), own.downgrade());
            entry.connect_clicked(move |_| {
                if let Some(menu) = menu.upgrade() {
                    menu.popdown();
                }
                if let Some(pressed) = pressed.upgrade() {
                    pressed.emit_clicked();
                }
            });
            // A star says what pressing it would do now.
            let entry = entry.downgrade();
            own.connect_tooltip_text_notify(move |own| {
                let look = entry.upgrade().and_then(|entry| entry.child());
                if let Some(look) = look.and_downcast::<adw::ButtonContent>() {
                    look.set_label(&own.tooltip_text().unwrap_or_default());
                    look.set_icon_name(&own.icon_name().unwrap_or_default());
                }
            });
        }
        let more_pill = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        more_pill.append(&more);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.add_css_class("conversation-head");
        let avatar = crate::avatar::new(40, Some(other), true);
        self.picture(&avatar, address);
        avatar.set_valign(gtk::Align::Start);
        header.append(&avatar);
        header.append(&names);
        (header, actions, more_pill)
    }

    /// Mutes a conversation, or lets its new mail be told of again. Its
    /// tooltip says which, as it also names it in the menu.
    fn mute_button(self: &Rc<Self>, thread_id: &str, muted: bool) -> gtk::Button {
        let look = |button: &gtk::Button, muted: bool| {
            button.set_icon_name(if muted {
                "preferences-system-notifications-symbolic"
            } else {
                "notifications-disabled-symbolic"
            });
            button.set_tooltip_text(Some(if muted {
                t("chats.unmute")
            } else {
                t("chats.mute")
            }));
        };
        let button = round_button("notifications-disabled-symbolic", t("chats.mute"));
        look(&button, muted);
        let (w, id) = (Rc::downgrade(self), thread_id.to_string());
        let is_muted = Rc::new(Cell::new(muted));
        button.connect_clicked(move |button| {
            let Some(w) = w.upgrade() else { return };
            let (id, button, is_muted) = (id.clone(), button.downgrade(), is_muted.clone());
            glib::spawn_future_local(async move {
                let muted = !is_muted.get();
                let params = json!({ "thread_id": id, "muted": muted });
                if let Err(err) = w.core.call("mail.setMuted", params).await {
                    return w.say(&plain(&err));
                }
                is_muted.set(muted);
                if let Some(button) = button.upgrade() {
                    look(&button, muted);
                }
                w.reload_quiet();
            });
        });
        button
    }

    /// The name and address mail from `account` goes out with, from its
    /// address `from`, or its own when empty.
    fn own_name(&self, account: &str, from: &str) -> (String, String) {
        let accounts = self.accounts.borrow();
        let Some(account) = accounts.iter().find(|a| str_of(a, "id") == account) else {
            return (String::new(), from.to_string());
        };
        let own = str_of(account, "display_name");
        let alias = account["aliases"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|alias| !from.is_empty() && str_of(alias, "email").eq_ignore_ascii_case(from));
        match alias {
            Some(alias) => {
                let name = Some(str_of(alias, "name")).filter(|name| !name.is_empty());
                (name.unwrap_or(own), from.to_string())
            }
            None => (own, str_of(account, "email")),
        }
    }

    /// Meron's quick reply: write below the conversation and send, with the
    /// full editor a click away. `chosen` is the message it answers, if not the
    /// conversation, and `begun` what is written already.
    #[allow(clippy::too_many_arguments)]
    fn quick_reply(
        self: &Rc<Self>,
        reply: &Draft,
        extras: Vec<String>,
        begun: Begun,
        chosen: Option<&Value>,
        place: &Rc<ReplyBox>,
        sent: Rc<dyn Fn(Value)>,
    ) -> gtk::Box {
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(4)
            .bottom_margin(4)
            .left_margin(6)
            .right_margin(14)
            .accepts_tab(false)
            .build();
        // A text view has no placeholder of its own. This one sits where the
        // first line, and the cursor, are.
        // Whom it goes to is said below.
        let hint = label(t("composer.placeholders.quickMessage"), &["dim-label"]);
        hint.set_margin_start(6);
        hint.set_margin_top(4);
        hint.set_valign(gtk::Align::Start);
        hint.set_can_target(false);
        let overlay = gtk::Overlay::builder().child(&text).build();
        overlay.add_overlay(&hint);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(254)
            .hexpand(true)
            .child(&overlay)
            .build();
        scroll.add_css_class("reply-text");

        // feature: compose.attachments
        let attachments = Attachments::new(begun.files);
        let attach = round_button(
            "mail-attachment-symbolic",
            t("composer.actions.attachFiles"),
        );
        let (picking, w) = (attachments.clone(), self.clone());
        attach.connect_clicked(move |_| picking.pick(&w.window, &w.toasts));
        attachments.accept_images(&text, self.core.profile.draft_files(""), &self.toasts);
        // In the menu beside it, with sending later.
        let choice = |icon: &str, text: &str| {
            gtk::Button::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name(icon)
                        .label(text)
                        .halign(gtk::Align::Start)
                        .build(),
                )
                .css_classes(["flat"])
                .build()
        };
        let full = choice(
            "view-fullscreen-symbolic",
            t("composer.actions.openFullEditor"),
        );
        full.set_widget_name(hotkeys::FULL_EDITOR);
        text.set_widget_name(hotkeys::QUICK_REPLY);
        let send = gtk::Button::from_icon_name("meron-send-symbolic");
        send.set_tooltip_text(Some(&send_with(if self.prefs.enter_sends() {
            "Enter"
        } else {
            "Ctrl+Enter"
        })));
        send.add_css_class("circular");
        send.add_css_class("suggested-action");
        send.set_sensitive(false);
        for button in [&attach, &send] {
            button.set_valign(gtk::Align::Center);
        }
        // Whom Reply all would add, copied in from the recipients' line.
        let added: Rc<RefCell<Vec<String>>> = Rc::default();

        // The files sit in the reply's card, above what is written.
        let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        card.add_css_class("quick-reply");
        // Around the text and between the buttons, a press is for the text.
        let press = gtk::GestureClick::new();
        let into = text.downgrade();
        press.connect_pressed(move |_, _, _, _| {
            if let Some(text) = into.upgrade() {
                text.grab_focus();
            }
        });
        card.add_controller(press);

        let buffer = text.buffer();
        // Something to send: words, or files alone. The card says so, for
        // whatever would close it.
        // The attachments, the text and the lock keep this, so it holds what
        // it looks at weakly: a closed conversation would stay in memory.
        let slot = Rc::new(RefCell::new(Keeper::new(&self.core)));
        let can_send = {
            let keeper = Rc::downgrade(&slot);
            let (buffer, attachments, ready, unsent) = (
                buffer.downgrade(),
                attachments.downgrade(),
                send.downgrade(),
                card.downgrade(),
            );
            move || {
                let (Some(buffer), Some(ready)) = (buffer.upgrade(), ready.upgrade()) else {
                    return;
                };
                let words = !buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .trim()
                    .is_empty();
                let (files, pending) =
                    attachments.upgrade().map_or((false, false), |attachments| {
                        (!attachments.is_empty(), attachments.is_pending())
                    });
                ready.set_sensitive((words || files) && !pending);
                if let Some(slot) = keeper.upgrade() {
                    let keeper = slot.borrow().clone();
                    keeper.changed();
                }
                if let Some(card) = unsent.upgrade() {
                    if words || files || pending {
                        card.add_css_class(UNSENT);
                    } else {
                        card.remove_css_class(UNSENT);
                    }
                }
            }
        };
        let shown = hint.clone();
        let on_text = can_send.clone();
        buffer.connect_changed(move |buffer| {
            shown.set_visible(buffer.char_count() == 0);
            on_text();
        });
        attachments.connect_changed(can_send.clone());

        // Encrypted when what it answers was, or everyone has a key.
        let lock = {
            let (reply, added) = (reply.clone(), added.clone());
            Lock::new(self, reply.secrecy.clone(), move || Route {
                account: reply.account.clone(),
                from: reply.from.clone(),
                to: vec![
                    reply.to.clone(),
                    crate::compose::cc_with(&reply.cc, &added.borrow()),
                    reply.bcc.clone(),
                ],
                in_reply_to: reply.in_reply_to.clone(),
            })
        };

        // The reply as it goes out, signed below what is written, unless this
        // one isn't to be.
        let signature = self.signature_of(&reply.account);
        let signs = gtk::ToggleButton::builder()
            .icon_name("document-edit-symbolic")
            .active(!begun.unsigned)
            .valign(gtk::Align::Center)
            .visible(!signature.is_empty())
            .css_classes(["flat", "circular"])
            .build();
        {
            let (signature, on_sign) = (signature.clone(), can_send.clone());
            let say = move |signs: &gtk::ToggleButton| {
                signs.set_tooltip_text(Some(&if signs.is_active() {
                    format!("{}\n\n{signature}", t("composer.signature.on"))
                } else {
                    t("composer.signature.off").to_string()
                }));
            };
            say(&signs);
            signs.connect_toggled(move |signs| {
                say(signs);
                on_sign();
            });
        }
        let written = {
            let (buffer, files) = (buffer.clone(), attachments.clone());
            let lock = lock.clone();
            let (reply, added) = (reply.clone(), added.clone());
            let signs = signs.downgrade();
            move || {
                let signed = signs.upgrade().is_none_or(|signs| signs.is_active());
                let signature = if signed { signature.as_str() } else { "" };
                let text = buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string();
                let files = files.files();
                let blank = text.trim().is_empty() && files.is_empty();
                let draft = Draft {
                    body: if blank {
                        String::new()
                    } else {
                        crate::compose::with_quote(
                            &crate::signature::sign_reply(&text, signature),
                            &reply.quote,
                        )
                    },
                    quote: String::new(),
                    attachments: files,
                    cc: crate::compose::cc_with(&reply.cc, &added.borrow()),
                    secrecy: if blank {
                        Secrecy::default()
                    } else {
                        lock.secrecy()
                    },
                    ..reply.clone()
                };
                Written { draft, blank }
            }
        };
        // That it can't be saved is said once, not at every pause.
        let told = {
            let w = Rc::downgrade(self);
            move || {
                let (w, failed) = (w.clone(), Cell::new(false));
                move |saved: Saved| match saved {
                    Saved::Failed(err) => {
                        if !failed.replace(true)
                            && let Some(w) = w.upgrade()
                        {
                            w.say(&because(t("mobile.status.draftSaveFailed"), &err));
                        }
                    }
                    _ => failed.set(false),
                }
            }
        };
        let new_keeper = {
            let (core, written, told) = (self.core.clone(), written.clone(), told.clone());
            Rc::new(move || {
                let keeper = Keeper::new(&core);
                keeper.follow(written.clone(), told());
                keeper
            })
        };
        // Written already, it goes on in the draft it was kept in.
        *slot.borrow_mut() = match begun.keeper {
            Some(keeper) => {
                keeper.follow(written.clone(), told());
                keeper
            }
            None => new_keeper(),
        };
        let changed = can_send.clone();
        lock.connect_changed(move |_| changed());
        let adding = attachments.downgrade();
        let looked_after = Writing {
            place: card.clone().upcast::<gtk::Widget>().downgrade(),
            keeper: slot.clone(),
            pending: Rc::new(move || adding.upgrade().is_some_and(|files| files.is_pending())),
        };
        self.look_after(looked_after.clone());

        let (recipients, plain_again) =
            recipients_line(reply, extras, added.clone(), full.clone(), &lock).unzip();

        // The next reply answers the conversation again.
        let done_with = chosen.is_some().then(|| place.clone());
        let moved_on = done_with.clone();
        let replying = Rc::downgrade(place);
        let moved_from = replying.clone();

        // The draft moves to a tab of its own, as Meron's full editor does.
        let (w, draft) = (self.clone(), reply.clone());
        let (moving, moving_files) = (buffer.clone(), attachments.clone());
        let moving_added = added.clone();
        let moved_plain = plain_again.clone();
        let (moving_slot, starting) = (slot.clone(), new_keeper.clone());
        let moving_lock = lock.clone();
        let moving_signs = signs.downgrade();
        full.connect_clicked(move |_| {
            let body = moving
                .text(&moving.start_iter(), &moving.end_iter(), false)
                .to_string();
            if moving_files.wait_for_pending(&w.toasts) {
                return;
            }
            // Taken out of the box only once the editor has them, with the
            // draft kept of them.
            let keeper = moving_slot.borrow().clone();
            w.come_forward();
            let signs = moving_signs.upgrade();
            let opened = w.compose_from(
                Draft {
                    body,
                    attachments: moving_files.files(),
                    cc: crate::compose::cc_with(&draft.cc, &moving_added.borrow()),
                    secrecy: moving_lock.secrecy(),
                    ..draft.clone()
                },
                Opening {
                    keeper: Some(keeper),
                    // Taken off here, it stays off there.
                    signed: signs.as_ref().is_some_and(|signs| !signs.is_active()),
                    ..Opening::default()
                },
            );
            if opened {
                // Emptying the box is no change to either draft: the next one
                // is followed from when it is empty.
                moving_slot.replace(Keeper::new(&w.core));
                moving.set_text("");
                if let Some(signs) = &signs {
                    signs.set_active(true);
                }
                moving_files.clear();
                // Whom it copied in went with it: the next reply starts plain.
                if let Some(plain_again) = &moved_plain {
                    plain_again();
                }
                moving_lock.restart(draft.secrecy.clone());
                let fresh = starting();
                moving_slot.replace(fresh);
                if let Some(place) = &moved_on {
                    place.answer(None);
                } else if let Some(place) = moved_from.upgrade() {
                    place.catch_up();
                }
            }
        });

        // feature: compose.send
        let (w, draft) = (self.clone(), reply.clone());
        let (sending_slot, starting) = (slot.clone(), new_keeper.clone());
        let plain_again = plain_again.clone();
        // The button keeps this, which mustn't keep the button.
        let (sending, button) = (buffer.clone(), send.downgrade());
        let (writing, to_full) = (text.downgrade(), full.clone());
        let (files, attaching) = (attachments.clone(), attach.clone());
        // Whom it goes to opens the full editor, or changes the Cc: not while
        // the reply goes out.
        let addressing = recipients.clone();
        let sending_lock = lock.clone();
        let sending_signs = signs.downgrade();
        let (reply_secrecy, quoted) = (reply.secrecy.clone(), reply.quote.clone());
        let busy = Rc::new(Cell::new(false));
        // What is written moves to the box made in place of this one.
        let take: Take = {
            let (w, busy, slot) = (Rc::downgrade(self), busy.clone(), slot.clone());
            let (buffer, files, lock) = (buffer.clone(), attachments.clone(), lock.clone());
            let signs = signs.downgrade();
            Box::new(move || {
                let w = w.upgrade()?;
                if busy.get() || files.wait_for_pending(&w.toasts) {
                    return None;
                }
                let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                let mut begun = Begun {
                    text: text.to_string(),
                    files: files.files(),
                    ..Begun::default()
                };
                let keeper = slot.replace(Keeper::new(&w.core));
                // One with a copy in Drafts has yet to take it out of there.
                if !begun.is_blank() || keeper.has_copy() {
                    begun.keeper = Some(keeper);
                } else {
                    keeper.close();
                }
                begun.locked = !begun.is_blank() && lock.secrecy().on;
                begun.unsigned = signs.upgrade().is_some_and(|signs| !signs.is_active());
                w.forget(std::slice::from_ref(&looked_after));
                Some(begun)
            })
        };
        place.take.replace(Some(take));
        let (copied, locked) = (added.clone(), Rc::downgrade(&lock));
        place.chosen.replace(Some(Box::new(move || {
            !copied.borrow().is_empty() || locked.upgrade().is_some_and(|lock| lock.is_chosen())
        })));
        let do_send = move |at: Option<i64>| {
            let (Some(button), Some(writing)) = (button.upgrade(), writing.upgrade()) else {
                return;
            };
            let body = sending
                .text(&sending.start_iter(), &sending.end_iter(), false)
                .to_string();
            // Files still being looked at come first, so a reply of only
            // a file says why it waits.
            if busy.get()
                || files.wait_for_pending(&w.toasts)
                || (body.trim().is_empty() && files.is_empty())
            {
                return;
            }
            // Nobody to answer, as in a thread of only one's own mail: the
            // full editor takes the reply, where someone can be added.
            if draft.to.trim().is_empty() {
                w.toasts.add_toast(adw::Toast::new(t(
                    "composer.status.addRecipientBeforeSending",
                )));
                to_full.emit_clicked();
                return;
            }
            // While it goes out, the reply can't be changed or moved.
            busy.set(true);
            w.sends.set(w.sends.get() + 1);
            button.set_sensitive(false);
            writing.set_sensitive(false);
            to_full.set_sensitive(false);
            attaching.set_sensitive(false);
            if let Some(addressing) = &addressing {
                addressing.set_sensitive(false);
            }
            files.set_locked(true);
            let mut draft = written().draft;
            let addressing = addressing.clone();
            let (lock, usual) = (sending_lock.clone(), reply_secrecy.clone());
            let signs = sending_signs.clone();
            let quote = quoted.clone();
            let (w, sending, button, writing, to_full, attaching, files, busy, sent) = (
                w.clone(),
                sending.clone(),
                button,
                writing,
                to_full.clone(),
                attaching.clone(),
                files.clone(),
                busy.clone(),
                sent.clone(),
            );
            let plain_again = plain_again.clone();
            let (done_with, replying) = (done_with.clone(), replying.clone());
            let (slot, starting) = (sending_slot.clone(), starting.clone());
            glib::spawn_future_local(async move {
                // A save under way comes first, and none crosses the send.
                let keeper = slot.borrow().clone();
                let ready = match w.sure_to_send_again(&keeper).await {
                    true => lock.ready().await,
                    false => Err(String::new()),
                };
                let turn = keeper.turn().await;
                // The files as they are now, read again: one may have
                // changed since it was attached.
                let checked = match ready {
                    Ok(secrecy) => {
                        draft.secrecy = secrecy;
                        files.checked().await
                    }
                    Err(err) => Err(err),
                };
                let (draft, result) = match checked {
                    Ok(checked) => {
                        let draft = Draft {
                            attachments: checked,
                            ..draft
                        };
                        let result = match at {
                            Some(at) => w
                                .schedule(draft.clone(), at)
                                .await
                                .map(|()| json!({}))
                                .map_err(|err| because(t("compose.toast.sendFailed"), &err)),
                            None => w
                                .core
                                .call("send", draft.send_params())
                                .await
                                .map_err(|err| {
                                    keeper.failed_to_go(&err);
                                    crate::compose::send_failed(&err)
                                }),
                        };
                        (draft, result)
                    }
                    // Nothing to say when the user thought better of it.
                    Err(err) if err.is_empty() => (draft, Err(err)),
                    Err(err) => (draft, Err(because(t("compose.toast.sendFailed"), &err))),
                };
                busy.set(false);
                w.sends.set(w.sends.get() - 1);
                if result.is_err() {
                    w.sends_kept.set(w.sends_kept.get() + 1);
                }
                writing.set_sensitive(true);
                to_full.set_sensitive(true);
                attaching.set_sensitive(true);
                if let Some(addressing) = &addressing {
                    addressing.set_sensitive(true);
                }
                files.set_locked(false);
                match result {
                    Ok(result) => {
                        // What is written next is another reply.
                        let ending = {
                            let (w, keeper) = (w.clone(), keeper.clone());
                            keeper.close();
                            // It is still to leave Drafts, which quitting
                            // waits for as well.
                            w.sends.set(w.sends.get() + 1);
                            async move {
                                if let Err(err) = keeper.end(&turn).await {
                                    let done = if at.is_some() {
                                        t("scheduled.title")
                                    } else {
                                        t("folders.roles.sent")
                                    };
                                    w.say(&because(
                                        &format!("{}. {}", done, t("composer.draftStillThere")),
                                        &err,
                                    ));
                                }
                                w.sends.set(w.sends.get() - 1);
                            }
                        };
                        sending.set_text("");
                        files.clear();
                        if let Some(signs) = signs.upgrade() {
                            signs.set_active(true);
                        }
                        // The next reply starts as a plain one, as in Meron.
                        if let Some(plain_again) = &plain_again {
                            plain_again();
                        }
                        lock.restart(usual);
                        slot.replace(starting());
                        if let Some(place) = &done_with {
                            place.answer(None);
                        } else if let Some(place) = replying.upgrade() {
                            place.catch_up();
                        }
                        // Listed under Scheduled until it goes, not here.
                        if at.is_some() {
                            w.say(t("scheduled.saved"));
                            w.outbox_changed();
                            ending.await;
                            return w.reload_quiet();
                        }
                        // Shown as sent until the conversation reads the
                        // copy from the server.
                        let attachments: Vec<Value> = draft
                            .attachments
                            .iter()
                            .map(|file| json!({ "filename": file.name, "size": file.size, "sent": true }))
                            .collect();
                        let now = Local::now().timestamp();
                        // Folded in the conversation, as in the others.
                        let quote_start = draft
                            .body
                            .strip_suffix(&quote)
                            .filter(|_| !quote.is_empty())
                            .map(|own| own.encode_utf16().count());
                        let (from_name, from_addr) = w.own_name(&draft.account, &draft.from);
                        sent(json!({
                            "id": fold::stand_in(&draft.body, now),
                            "outgoing": true,
                            "from_name": from_name,
                            "from_addr": from_addr,
                            "to": draft.to,
                            "body": draft.body,
                            "body_quote_start": quote_start,
                            "attachments": attachments,
                            "date": now,
                            "crypto": draft.secrecy.on.then(|| json!({
                                "encrypted": true,
                                "signed": true,
                                "trust": "verified",
                                "own": true,
                            })),
                        }));
                        w.warn_undelivered(&result);
                        ending.await;
                        w.reload_quiet();
                    }
                    Err(err) => {
                        // The reply stays in the box, to send again.
                        button.set_sensitive(true);
                        if !err.is_empty() {
                            w.say(&err);
                        }
                    }
                }
            });
        };
        let (on_click, on_time) = (do_send.clone(), do_send);
        send.connect_clicked(move |_| on_click(None));
        // As in Meron, one menu for sending later and the full editor. The
        // times to send at take the place of its choices.
        let popover = gtk::Popover::builder()
            .has_arrow(false)
            .css_classes(["menu-list"])
            .build();
        let times = crate::outbox::send_times(self, &popover, move |at| on_time(Some(at)));
        let later = choice("alarm-symbolic", t("scheduled.sendLater"));
        later.set_visible(crate::outbox::can_send_later(self));
        send.bind_property("sensitive", &later, "sensitive")
            .sync_create()
            .build();
        let choices = gtk::Box::new(gtk::Orientation::Vertical, 0);
        choices.append(&later);
        choices.append(&full);
        let views = gtk::Stack::builder()
            .vhomogeneous(false)
            .hhomogeneous(false)
            .build();
        views.add_named(&choices, Some("choices"));
        views.add_named(&times, Some("times"));
        popover.set_child(Some(&views));
        let shown = views.downgrade();
        popover.connect_show(move |_| {
            if let Some(views) = shown.upgrade() {
                views.set_visible_child_name("choices");
            }
        });
        let shown = views.downgrade();
        later.connect_clicked(move |_| {
            if let Some(views) = shown.upgrade() {
                views.set_visible_child_name("times");
            }
        });
        let closing = popover.downgrade();
        full.connect_clicked(move |_| {
            if let Some(popover) = closing.upgrade() {
                popover.popdown();
            }
        });
        let actions = gtk::MenuButton::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(t("chat.moreActions"))
            .valign(gtk::Align::Center)
            .direction(gtk::ArrowType::Up)
            .popover(&popover)
            .css_classes(["flat", "circular"])
            .build();
        let w = Rc::downgrade(self);
        crate::forms::submit_on_enter(&card, &send, move || {
            w.upgrade().is_some_and(|w| w.prefs.enter_sends())
        });

        // As in Meron: the text has the box's whole width, and the buttons a
        // line of their own below it, with whom the reply goes to against
        // the send button.
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.append(&attach);
        bar.append(&actions);
        let [sign, padlock] = lock.buttons();
        bar.append(padlock);
        bar.append(sign);
        bar.append(&signs);
        let gap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        gap.set_hexpand(true);
        bar.append(&gap);
        if let Some(recipients) = &recipients {
            bar.append(recipients);
        }
        bar.append(&send);
        if let Some(message) = chosen {
            card.append(&chosen_strip(message, place));
        }
        card.append(attachments.widget());
        card.append(&scroll);
        card.append(lock.notes());
        card.append(&bar);
        attachments.accept_own_drops(&card, &self.toasts);
        place.files.replace(Some(attachments.downgrade()));
        // Now that all that follows it is there.
        buffer.set_text(&begun.text);
        can_send();
        card
    }
}

/// What is written in a quick reply, on its way to another box.
#[derive(Default)]
struct Begun {
    text: String,
    files: Vec<Attached>,
    /// Keeps its draft already.
    keeper: Option<Rc<Keeper>>,
    /// It was to go out encrypted.
    locked: bool,
    /// It was to go out without the signature.
    unsigned: bool,
}

impl Begun {
    fn is_blank(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty()
    }
}

/// Takes what is written out of a quick reply. None while it is on its way, or
/// waits for a file.
type Take = Box<dyn Fn() -> Option<Begun>>;

/// Puts a quick reply to a message, or to the conversation, in its place.
type MakeReply = Box<dyn Fn(&Rc<ReplyBox>, Option<&Value>, Begun)>;

/// Where a conversation's quick reply is written, made anew for each message
/// it is to answer.
struct ReplyBox {
    place: glib::WeakRef<gtk::Box>,
    take: RefCell<Option<Take>>,
    /// The attachments of the reply there now.
    files: RefCell<Option<WeakAttachments>>,
    /// Whether the user chose whom to copy in, or whether to encrypt.
    chosen: RefCell<Option<Box<dyn Fn() -> bool>>>,
    /// What it answers the conversation with, whom Reply All would add to it
    /// included. None while it answers a message chosen.
    answers: RefCell<Option<Answers>>,
    /// The same for the conversation as it is now.
    now: Box<dyn Fn() -> Option<Answers>>,
    make: MakeReply,
}

type Answers = (Draft, Vec<String>);

impl ReplyBox {
    /// Answer `chosen`, or the conversation, with what is written already.
    /// Whether that can be changed now.
    fn answer(self: &Rc<Self>, chosen: Option<&Value>) -> bool {
        let begun = self.take.borrow().as_ref().and_then(|take| take());
        let Some(begun) = begun else { return false };
        (self.make)(self, chosen, begun);
        true
    }

    /// The conversation changed: answer its newest message, unless something
    /// is written to another already.
    fn catch_up(self: &Rc<Self>) {
        let Some(place) = self.place.upgrade() else {
            return;
        };
        if self.answers.borrow().is_none() || has_unsent_reply(place.upcast_ref()) {
            return;
        }
        // That is about those it goes to now.
        if self.chosen.borrow().as_ref().is_some_and(|chosen| chosen()) {
            return;
        }
        let now = (self.now)();
        if now.is_none() || now == *self.answers.borrow() {
            return;
        }
        let text = || hotkeys::named(place.upcast_ref(), hotkeys::QUICK_REPLY);
        let writing = text().is_some_and(|text| text.has_focus());
        // What is typed next goes on into the box made in its place.
        if self.answer(None)
            && writing
            && let Some(text) = text()
        {
            text.grab_focus();
        }
    }
}

/// The message a quick reply answers, over its text: who wrote it, how it
/// begins, and a way back to answering the conversation.
fn chosen_strip(message: &Value, place: &Rc<ReplyBox>) -> gtk::Box {
    let line = if message["crypto"]["encrypted"] == true {
        t("crypto.encryptedNotQuoted").to_string()
    } else {
        let body = str_of(&crate::compose::without_quoted_tail(message), "body");
        let start: String = body.chars().take(400).collect();
        match start.split_whitespace().collect::<Vec<_>>().join(" ") {
            blank if blank.is_empty() => str_of(message, "subject"),
            start => start,
        }
    };
    let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
    words.set_hexpand(true);
    words.append(&label(
        &sender_name(message),
        &["caption-heading", "accent"],
    ));
    words.append(&label(&line, &["caption", "dim-label"]));
    let cancel = round_button("window-close-symbolic", t("buttons.cancel"));
    cancel.set_valign(gtk::Align::Center);
    let place = Rc::downgrade(place);
    cancel.connect_clicked(move |_| {
        if let Some(place) = place.upgrade() {
            place.answer(None);
        }
    });
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    strip.add_css_class("reply-chosen");
    strip.append(&gtk::Image::from_icon_name("mail-reply-sender-symbolic"));
    strip.append(&words);
    strip.append(&cancel);
    strip
}

/// Wait until `view` was on screen, in a window in use, for `seconds` in a
/// row. False when it goes away before.
async fn looked_at(view: gtk::Box, seconds: u32) -> bool {
    let shown = view.downgrade();
    // Only what shows it keeps it from here.
    drop(view);
    let mut left = seconds;
    while left > 0 {
        glib::timeout_future_seconds(1).await;
        let Some(view) = shown.upgrade().filter(|view| view.root().is_some()) else {
            return false;
        };
        let in_use = view
            .root()
            .and_downcast::<gtk::Window>()
            .is_some_and(|window| window.is_active());
        left = if view.is_mapped() && in_use {
            left - 1
        } else {
            seconds
        };
    }
    true
}

/// Marks a quick reply with words or files in it.
const UNSENT: &str = "unsent";

/// Whether a quick reply in `widget` has something not yet sent.
pub fn has_unsent_reply(widget: &gtk::Widget) -> bool {
    if widget.has_css_class(UNSENT) {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if has_unsent_reply(&widget) {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}

/// Whether `widget` is in a quick reply with nothing in it yet, which Esc on
/// the board may close, as Meron does: there is nothing to lose.
pub fn in_empty_reply(widget: &gtk::Widget) -> bool {
    let mut at = Some(widget.clone());
    while let Some(widget) = at {
        if widget.has_css_class("quick-reply") {
            return !widget.has_css_class(UNSENT);
        }
        // A chat keeps what is written in it.
        if widget.has_css_class("chat-pane") {
            return true;
        }
        at = widget.parent();
    }
    false
}

impl Window {
    /// Archive, move or delete the conversation `from` is in.
    pub fn remove_thread(
        self: Rc<Self>,
        ids: &MailThread,
        from: &impl IsA<gtk::Widget>,
        method: &'static str,
        params: Value,
        done: &str,
    ) {
        let (ids, from, done) = (
            ids.clone(),
            from.clone().upcast::<gtk::Widget>(),
            done.to_string(),
        );
        glib::spawn_future_local(async move {
            self.take_away(&ids, Some(&from), method, params, &done)
                .await;
        });
    }

    /// Open a draft in the editor, carrying on where it was left. Whether it
    /// could: one that can't be read whole would lose the rest as it is saved.
    /// It doesn't once it is no longer `wanted`.
    async fn edit_draft(
        self: &Rc<Self>,
        ids: &MailThread,
        draft: &Value,
        wanted_still: impl Fn() -> bool,
    ) -> bool {
        let id = str_of(draft, "message_id");
        if self.show_writing(&id) {
            return true;
        }
        let unread = matches!(
            draft["crypto"]["problem"].as_str(),
            Some("no_key" | "integrity" | "too_large" | "unreadable")
        );
        if draft["body_missing"].as_bool() == Some(true) || unread || id.trim().is_empty() {
            self.say(t("composer.draftUnreadable"));
            return false;
        }
        let keeper = Keeper::of(&self.core, &ids.account, &id);
        let (attachments, missing) = self.copy_files(draft, &keeper).await;
        if !wanted_still() {
            return false;
        }
        // Saved without one, the draft would lose it.
        if let Some(err) = missing {
            self.say(&because(t("composer.draftUnreadable"), &err));
            return false;
        }
        // Opened by another click meanwhile.
        if self.show_writing(&id) {
            return true;
        }
        let (opened, formatted) = with_formatting(draft, crate::drafts::reopened(draft));
        self.compose_from(
            Draft {
                account: ids.account.clone(),
                attachments,
                ..opened
            },
            Opening {
                keeper: Some(keeper),
                signed: true,
                formatted,
            },
        )
    }

    /// Copies of a message's files for the message `keeper` keeps, which drops
    /// them with it, and why the first of any missing couldn't be had.
    async fn copy_files(
        &self,
        message: &Value,
        keeper: &Rc<Keeper>,
    ) -> (Vec<Attached>, Option<String>) {
        let (mut wanted, mut missing) = (Vec::new(), None);
        for file in message["attachments"].as_array().into_iter().flatten() {
            let key = str_of(file, "key");
            match self.core.fetch_media(&key).await {
                Ok(source) => {
                    let root = self.core.profile.draft_files(&key);
                    wanted.push((source, root, file.clone()));
                }
                Err(_) => {
                    let why = t("mobile.status.attachmentNotCached").to_string();
                    missing.get_or_insert(why);
                }
            }
        }
        // Copied: the core drops its own as each save replaces the draft.
        let copied = gio::spawn_blocking(move || {
            let (mut copies, mut failed) = (Vec::new(), None);
            for (source, root, file) in wanted {
                match crate::files::copy_out(&source, &root, &str_of(&file, "filename")) {
                    Ok(path) => copies.push((path, file)),
                    Err(err) => {
                        failed.get_or_insert(err.to_string());
                    }
                }
            }
            (copies, failed)
        })
        .await;
        let (copies, failed) =
            copied.unwrap_or_else(|_| (Vec::new(), Some(t("mcp.failed").to_string())));
        keeper.owns_files(copies.iter().map(|(path, _)| path.clone()).collect());
        let files = copies
            .iter()
            .map(|(path, file)| Attached {
                path: path.to_string_lossy().into_owned(),
                name: str_of(file, "filename"),
                mime: str_of(file, "mime"),
                size: std::fs::metadata(path).map_or(0, |info| info.len()),
            })
            .collect();
        (files, missing.or(failed))
    }

    /// Open a message in the editor as a new one, its files with it.
    pub fn edit_as_new(self: &Rc<Self>, message: &Value) {
        let (w, message) = (self.clone(), message.clone());
        glib::spawn_future_local(async move {
            let keeper = Keeper::new(&w.core);
            let (attachments, missing) = w.copy_files(&message, &keeper).await;
            let (draft, formatted) = with_formatting(&message, crate::drafts::as_new(&message));
            let account = w.account(&draft.account);
            let from = account.map(|account| {
                crate::compose::answering_alias(&account, std::slice::from_ref(&message))
            });
            w.come_forward();
            let opened = w.compose_from(
                Draft {
                    from: from.unwrap_or_default(),
                    attachments,
                    ..draft
                },
                Opening {
                    keeper: Some(keeper),
                    signed: true,
                    formatted,
                },
            );
            // The rest is there to send.
            if let Some(why) = missing.filter(|_| opened) {
                w.say(&because(t("chat.filesNotAttached"), &why));
            }
        });
    }

    /// Pass on the latest of `messages`, its files with it.
    pub fn forward(self: &Rc<Self>, account: &str, messages: &[Value], subject: &str) {
        let draft = Draft {
            from: self.alias_answering(account, messages),
            ..Draft::forward(account, messages, subject)
        };
        let Some(message) = crate::compose::forwarded(messages).cloned() else {
            self.compose(draft);
            return;
        };
        let w = self.clone();
        glib::spawn_future_local(async move {
            let keeper = Keeper::new(&w.core);
            let (attachments, missing) = w.copy_files(&message, &keeper).await;
            let (draft, formatted) = crate::compose::with_forwarded_formatting(&message, draft);
            w.come_forward();
            let opened = w.compose_from(
                Draft {
                    attachments,
                    ..draft
                },
                Opening {
                    keeper: Some(keeper),
                    signed: false,
                    formatted,
                },
            );
            // The rest is there to send.
            if let Some(why) = missing.filter(|_| opened) {
                w.say(&because(t("chat.filesNotAttached"), &why));
            }
        });
    }

    /// Edit a draft shown in its conversation, read again first: it may have
    /// changed, or gone, since it was drawn.
    fn edit_shown_draft(self: Rc<Self>, ids: &MailThread, thread_id: &str, id: &str) {
        self.come_forward();
        let (ids, id) = (ids.clone(), id.to_string());
        let params = with(ids.params(), json!({ "thread_id": thread_id, "limit": 50 }));
        glib::spawn_future_local(async move {
            if self.show_writing(&id) {
                return;
            }
            self.saves_settled().await;
            let read = match self.core.call("messages.thread", params).await {
                Ok(read) => read,
                Err(err) => {
                    self.say(&plain(&err));
                    return;
                }
            };
            let draft = read["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|message| is_draft(message) && str_of(message, "message_id") == id);
            match draft {
                Some(draft) => {
                    self.edit_draft(&ids, draft, || true).await;
                }
                None => self.say(t("composer.status.draftChangedElsewhere")),
            }
        });
    }

    // feature: mail.save-attachment
    /// Save an attachment where the user picks, copied from the file the core
    /// keeps for it.
    pub fn save_attachment(self: &Rc<Self>, key: &str, filename: &str) {
        if self.core.media_file(key).is_none() {
            return self.say(t("mobile.status.attachmentNotCached"));
        }
        let key = key.to_string();
        let dialog = gtk::FileDialog::builder()
            // The mail's own words for it, and never a path.
            .initial_name(crate::files::plain_name(filename))
            .modal(true)
            .build();
        let w = self.clone();
        dialog.save(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |chosen| {
                // Nothing chosen: the dialog was canceled.
                let Ok(target) = chosen else { return };
                glib::spawn_future_local(async move {
                    let source = match w.core.fetch_media(&key).await {
                        Ok(source) => source,
                        Err(err) => return w.say(&plain(&err)),
                    };
                    let (copy, _progress) = gio::File::for_path(&source).copy_future(
                        &target,
                        gio::FileCopyFlags::OVERWRITE,
                        glib::Priority::DEFAULT,
                    );
                    match copy.await {
                        Ok(()) => {
                            let name = target.basename().unwrap_or_default();
                            w.say(&tf(
                                "chat.savedAttachment",
                                &[("filename", &name.display())],
                            ));
                        }
                        Err(err) => w.say(err.message()),
                    }
                });
            },
        );
    }

    /// One message as a bubble: the other side's on the left, yours on the
    /// right, drafts dashed. `formatted` shows its
    /// original formatting where it has any, else the text the core reads out
    /// of it.
    pub fn bubble(
        self: &Rc<Self>,
        message: &Value,
        formatted: bool,
        bodies: &Rc<Bodies>,
        search: &ThreadSearch,
        among: Among,
    ) -> gtk::Box {
        let html = str_of(message, "body_html");
        let formatted = formatted && !html.is_empty();
        let id = str_of(message, "id");
        let outgoing = message["outgoing"].as_bool().unwrap_or(false);
        let date = message["date"].as_i64().unwrap_or(0);
        fold::adopt_sent_copy(&id, outgoing, &str_of(message, "body"), date);
        let (fold, body) = FoldBox::new(&id, bodies);
        fold.reach_edge();
        if self.prefs.stacks() {
            // Closed to a line instead, as in Meron.
            fold.show_whole();
        }
        let mut remote = None;
        let mut page = None;
        if formatted {
            let shown = if self.shows_remote(message) {
                crate::remote::allowed(&html)
            } else {
                html.clone()
            };
            let blocked = crate::remote::is_blocked(&shown);
            let whole = Rc::new(RefCell::new(shown));
            let account = str_of(message, "account_id");
            let web = self.mail_html_view(whole.clone(), &account, &fold);
            search.add_page(&web, &id, &fold);
            page = Some(web.clone());
            if crate::remote::may_load(message) && blocked {
                let page = web.downgrade();
                let html = crate::remote::allowed(&html);
                remote = Some(self.remote_button(message, move || {
                    if let Some(page) = page.upgrade() {
                        page.load_html(&html, Some(MAIL_BASE));
                        whole.replace(html.clone());
                    }
                }));
            }
        } else {
            plain_body(message, &fold, Some(search));
        }
        // In the traditional layout the menu is always there, beside the time.
        let menu = self.message_menu(message, &among);
        let beside_time = self.prefs.stacks().then_some(&menu);
        let card = bubble_card(
            message,
            &body,
            formatted,
            &self.addressed_button(message),
            beside_time,
        );
        self.offer_message_menu(message, &among, &card, page.as_ref());
        self.offer_quoting(message, body.upcast_ref());
        self.place_translation(message, &card, &body);
        if let Some(strip) = self.seal_strip(message) {
            card.insert_child_after(&strip, card.first_child().as_ref());
        }
        if let Some(seal) = self.seal(message)
            && let Some(head) = card.first_child().and_downcast::<gtk::Box>()
        {
            head.insert_child_after(&seal, head.first_child().as_ref());
        }
        if let Some(remote) = remote
            && let Some(head) = card.first_child().and_downcast::<gtk::Box>()
        {
            // Behind the time, until it is used.
            let time = match beside_time {
                Some(menu) => menu.prev_sibling(),
                None => head.last_child(),
            };
            head.insert_child_after(&remote, time.as_ref());
        }
        let code = str_of(message, "verification_code");
        if !code.is_empty() {
            card.insert_child_after(&self.code_button(&code), card.first_child().as_ref());
        }
        if message["invite"].is_object() {
            card.insert_child_after(&self.invite_card(message), card.first_child().as_ref());
        }
        let files = self.attachment_list(message, &html, &among);
        if let Some(files) = files {
            card.append(&files);
        }
        card.append(&self.reaction_line(message));
        if let Some(edit) = among.edit.clone() {
            let button = gtk::Button::builder()
                .label(t("chat.actions.openDraft"))
                .halign(gtk::Align::End)
                .build();
            button.connect_clicked(move |_| edit());
            card.append(&button);
        }
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        if is_draft(message) {
            self.draft_bubbles
                .borrow_mut()
                .push((str_of(message, "message_id"), row.downgrade()));
        }
        let outgoing = message["outgoing"].as_bool().unwrap_or(false);
        row.set_halign(if formatted {
            gtk::Align::Fill
        } else if outgoing {
            gtk::Align::End
        } else {
            gtk::Align::Start
        });
        // Beside its writer's name in the traditional layout. A chat's bubble
        // gets one where several wrote (see `writer_picture`).
        if !outgoing && self.prefs.stacks() {
            let avatar = crate::avatar::new(32, Some(&sender_name(message)), true);
            self.picture(&avatar, &str_of(message, "from_addr"));
            avatar.set_valign(gtk::Align::End);
            row.append(&avatar);
        }
        if beside_time.is_some() {
            row.append(&card);
        } else {
            row.append(&self.with_actions(message, &among, &card, &menu));
        }
        row
    }

    /// The room beside a chat's bubble where several wrote, with its writer's
    /// avatar on the `first` of theirs in a row, as in a group chat.
    fn writer_picture(self: &Rc<Self>, message: &Value, first: bool) -> gtk::Box {
        let place = gtk::Box::new(gtk::Orientation::Vertical, 0);
        place.set_size_request(28, -1);
        if first {
            let avatar = crate::avatar::new(28, Some(&sender_name(message)), true);
            self.picture(&avatar, &str_of(message, "from_addr"));
            place.append(&avatar);
        }
        place
    }

    /// The one-time code the core found in a sign-in mail: a click copies it.
    fn code_button(self: &Rc<Self>, code: &str) -> gtk::Button {
        let digits = label(code, &["heading", "monospace"]);
        digits.set_ellipsize(gtk::pango::EllipsizeMode::None);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&gtk::Image::from_icon_name("dialog-password-symbolic"));
        line.append(&digits);
        line.append(&gtk::Image::from_icon_name("edit-copy-symbolic"));
        let button = gtk::Button::builder()
            .child(&line)
            .tooltip_text(t("notification.actionCopyCode"))
            .halign(gtk::Align::Start)
            .build();
        let (w, code) = (Rc::downgrade(self), code.to_string());
        button.connect_clicked(move |button| {
            button.clipboard().set_text(&code);
            if let Some(w) = w.upgrade() {
                w.say(t("notification.codeCopied"));
            }
        });
        button
    }

    /// A message's files, each opened with a click, or saved. Images its formatting
    /// already shows inline aren't counted, as in Meron.
    fn attachment_list(
        self: &Rc<Self>,
        message: &Value,
        html: &str,
        among: &Among,
    ) -> Option<gtk::FlowBox> {
        let files: Vec<&Value> = message["attachments"]
            .as_array()?
            .iter()
            .filter(|file| {
                let key = str_of(file, "key");
                key.is_empty() || !html.contains(&format!("/media/{key}"))
            })
            .collect();
        if files.is_empty() {
            return None;
        }
        let list = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(3)
            .build();
        list.add_css_class("attachments");
        for file in files {
            let (key, name) = (str_of(file, "key"), str_of(file, "filename"));
            let name = if name.is_empty() {
                t("chat.attachment").to_string()
            } else {
                name
            };
            let size = glib::format_size(file["size"].as_u64().unwrap_or(0));
            let opens = crate::files::openable(&name) && crate::files::openable(&key);
            let button = gtk::Button::builder()
                .child(
                    &adw::ButtonContent::builder()
                        .icon_name("mail-attachment-symbolic")
                        .label(format!("{name} · {size}"))
                        .build(),
                )
                .tooltip_text(if opens {
                    tf("chat.openFile", &[("filename", &name)])
                } else {
                    tf("chat.saveFile", &[("filename", &name)])
                })
                .build();
            if key.is_empty() {
                button.set_sensitive(false);
                button.set_tooltip_text(Some(if file["sent"].as_bool().unwrap_or(false) {
                    t("folders.roles.sent")
                } else if file["oversized"].as_bool().unwrap_or(false) {
                    t("chat.tooLargeToKeep")
                } else {
                    t("mobile.status.attachmentNotCached")
                }));
            }
            let (w, opening, named) = (self.clone(), key.clone(), name.clone());
            if crate::gallery::is_picture(file) && opens {
                // Among the others of its conversation, where it is in one.
                let (own, all) = (message.clone(), among.messages.clone());
                button.connect_clicked(move |_| {
                    let all = all.upgrade().map(|all| all.borrow().clone());
                    w.show_attached(&all.unwrap_or_else(|| vec![own.clone()]), &opening);
                });
            } else {
                button.connect_clicked(move |_| w.open_attachment(&opening, &named));
            }
            if !key.is_empty() {
                self.drag_attachment(&button, &key, &name);
            }
            if !opens {
                list.append(&button);
                continue;
            }
            let save = gtk::Button::from_icon_name("document-save-symbolic");
            save.set_tooltip_text(Some(&tf("chat.saveFile", &[("filename", &name)])));
            let w = self.clone();
            save.connect_clicked(move |_| w.save_attachment(&key, &name));
            let pair = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            pair.add_css_class("linked");
            pair.append(&button);
            pair.append(&save);
            list.append(&pair);
        }
        Some(list)
    }

    /// A message's original formatting, as the core cleaned it: no scripts,
    /// and remote images only where the account allows them. `whole` is what
    /// it loads again should it have to.
    fn mail_html_view(
        self: &Rc<Self>,
        whole: Rc<RefCell<String>>,
        account: &str,
        fold: &FoldBox,
    ) -> webkit::WebView {
        serve_media(&self.core);
        let web = webkit::WebView::builder()
            .network_session(&self.mail_session(account))
            .build();
        if let Some(settings) = WebViewExt::settings(&web) {
            // The mail's own scripts never run; only the measuring and the
            // quote toggle below do.
            settings.set_enable_javascript_markup(false);
        }
        web.set_hexpand(true);
        web.set_size_request(-1, 120);
        web.set_zoom_level(self.prefs.message_scale());
        if let Some(content) = web.user_content_manager() {
            let font = crate::prefs::css_families(&crate::prefs::message_font());
            if !font.is_empty() {
                // The reader's own style: what the mail sets goes before it.
                content.add_style_sheet(&webkit::UserStyleSheet::new(
                    &format!("html, body {{ font-family: {font}; }}"),
                    webkit::UserContentInjectedFrames::TopFrame,
                    webkit::UserStyleLevel::User,
                    &[],
                    &[],
                ));
            }
            content.add_style_sheet(&webkit::UserStyleSheet::new(
                WHOLE_PAGE_CSS,
                webkit::UserContentInjectedFrames::TopFrame,
                webkit::UserStyleLevel::User,
                &[],
                &[],
            ));
            if self.prefs.fits_wide() {
                run_in_page(&content, FIT_WIDE_SCRIPT);
            }
            // After what fits its parts: measured as they are then.
            run_in_page(&content, WIDTH_SCRIPT);
            content.register_script_message_handler("meronWidth", None);
            let page = web.downgrade();
            content.connect_script_message_received(Some("meronWidth"), move |_, _| {
                if let Some(page) = page.upgrade() {
                    fit_page_height(&page);
                }
            });
            run_in_page(&content, TOGGLE_SCRIPT);
            content.register_script_message_handler("meronToggle", None);
            let (weak, page) = (fold.downgrade(), web.downgrade());
            content.connect_script_message_received(Some("meronToggle"), move |_, value| {
                if let Some(fold) = weak.upgrade() {
                    match value.to_str().as_str() {
                        "opened" => fold.part_opened(),
                        "closed" => fold.hold(),
                        _ => {}
                    }
                }
                if let Some(page) = page.upgrade() {
                    fit_page(&page);
                }
            });
        }
        if self.prefs.dark_bodies()
            && adw::StyleManager::default().is_dark()
            && let Some(content) = web.user_content_manager()
        {
            content.add_style_sheet(&webkit::UserStyleSheet::new(
                DARK_BODY_CSS,
                webkit::UserContentInjectedFrames::TopFrame,
                webkit::UserStyleLevel::User,
                &[],
                &[],
            ));
            run_in_page(&content, DARK_ALREADY_SCRIPT);
        }
        // A click (on a link, or the quote's toggle) leaves keyboard focus
        // where it is: focused, the view would scroll the conversation to the
        // top of a message taller than it.
        web.set_focus_on_click(false);
        if let Some(content) = web.user_content_manager() {
            fold_quote_in_page(&content, &web, fold);
            thread_search::searchable(&content);
        }
        self.enlarge_pictures(&web);
        // feature: mail.copy-image
        // WebKit's own menu copies and saves an image. What would open here,
        // where there is nowhere to open it, goes.
        web.connect_context_menu(|_, menu, _| {
            use webkit::ContextMenuAction as Action;
            for item in menu.items() {
                if matches!(
                    item.stock_action(),
                    Action::OpenImageInNewWindow
                        | Action::CopyImageUrlToClipboard
                        | Action::OpenLinkInNewWindow
                        | Action::OpenFrameInNewWindow
                        | Action::DownloadLinkToDisk
                        | Action::GoBack
                        | Action::GoForward
                        | Action::Stop
                        | Action::Reload
                ) {
                    menu.remove(&item);
                }
            }
            // The message's own menu may take its place.
            false
        });
        web.load_html(&whole.borrow(), Some(MAIL_BASE));
        follow_links_within(&web);
        crate::open_links_outside(&web);
        show_where_links_go(&web);
        // Its process can end by itself, and leaves a still picture. Not for
        // ever, where the mail is what ends it.
        let again = Cell::new(2);
        web.connect_web_process_terminated(move |web, why| {
            eprintln!("meron-gnome: the process showing a mail ended: {why:?}");
            if again.get() > 0 {
                again.set(again.get() - 1);
                web.load_html(&whole.borrow(), Some(MAIL_BASE));
            }
        });
        // A web view doesn't grow with its page, so it takes the page's height
        // once loaded.
        web.connect_load_changed(|web, event| {
            if event == webkit::LoadEvent::Finished {
                fit_page(web);
            }
        });
        // On another screen it may be another height at most.
        web.connect_scale_factor_notify(fit_page_height);
        fold.set_wanted(None);
        let closing = web.downgrade();
        fold.set_content(&web, move || {
            if let Some(web) = closing.upgrade() {
                web.evaluate_javascript(
                    "window.meronCloseQuote && window.meronCloseQuote()",
                    None,
                    None,
                    None::<&gio::Cancellable>,
                    move |_| {},
                );
                fit_page(&web);
            }
        });
        web
    }
}

/// Says where the link under the pointer goes, which its text may not tell,
/// or tell wrong.
pub fn show_where_links_go(web: &webkit::WebView) {
    let under = Rc::new(RefCell::new(None::<glib::GString>));
    let known = under.clone();
    web.connect_mouse_target_changed(move |web, target, _| {
        let link = target
            .link_uri()
            .filter(|link| target.context_is_link() && !link.starts_with(MAIL_BASE));
        if *known.borrow() == link {
            return;
        }
        let shown = link.is_some();
        known.replace(link);
        // What the page itself has to say of a part is told by WebKit.
        if shown {
            web.set_has_tooltip(true);
        }
        web.trigger_tooltip_query();
    });
    web.connect_query_tooltip(move |_, _, _, _, tooltip| match &*under.borrow() {
        Some(link) => {
            tooltip.set_text(Some(link));
            true
        }
        None => false,
    });
}

/// Links to a part of the same mail, as in "Jump to the terms", go there: the
/// page doesn't scroll itself, but the conversation it is in.
fn follow_links_within(web: &webkit::WebView) {
    web.connect_decide_policy(|web, decision, kind| {
        let to = decision
            .downcast_ref::<webkit::NavigationPolicyDecision>()
            .filter(|_| kind == webkit::PolicyDecisionType::NavigationAction)
            .and_then(|decision| decision.navigation_action())
            .filter(|action| action.navigation_type() == webkit::NavigationType::LinkClicked)
            .and_then(|action| action.request())
            .and_then(|request| request.uri());
        let part = to.and_then(|to| {
            let part = to.strip_prefix(MAIL_BASE)?.strip_prefix('#')?;
            glib::Uri::unescape_string(part, None)
        });
        let Some(part) = part else { return false };
        decision.ignore();
        let script = format!(
            "(() => {{
               const name = {};
               const part = document.getElementById(name) || document.getElementsByName(name)[0];
               return part ? part.getBoundingClientRect().top + window.scrollY : -1;
             }})()",
            json!(part.as_str())
        );
        let page = web.downgrade();
        web.evaluate_javascript(&script, None, None, None::<&gio::Cancellable>, move |top| {
            let top = top.map_or(-1.0, |top| top.to_double());
            if let Some(web) = page.upgrade().filter(|_| top >= 0.0) {
                let top = top * web.zoom_level();
                if let Some(fold) = web.parent().and_downcast::<FoldBox>() {
                    fold.hold();
                    // Opened where that is cut off.
                    fold.focused_at(top + 24.0);
                }
                let laid_out = web.downgrade();
                fold::after_layout(&web, move || {
                    if let Some(web) = laid_out.upgrade() {
                        scroll_to(&web, top);
                    }
                });
            }
        });
        true
    });
}

/// Scroll what `widget` is in to `y` in it, below what floats over the top.
fn scroll_to(widget: &impl IsA<gtk::Widget>, y: f64) {
    const ABOVE: f64 = 72.0;
    let view = widget.ancestor(gtk::Viewport::static_type());
    let Some(view) = view.and_downcast::<gtk::Viewport>() else {
        return;
    };
    let (Some(scroll), Some(content)) = (view.vadjustment(), view.child()) else {
        return;
    };
    if let Some(bounds) = widget.compute_bounds(&content) {
        scroll.set_value(f64::from(bounds.y()) + y - ABOVE);
    }
}

/// The core's name for the file a page has at `address`.
pub fn media_key(address: &str) -> Option<String> {
    let key = address.strip_prefix("meron-media://mail/media/")?;
    glib::Uri::unescape_string(key, None).map(|key| key.to_string())
}

/// Serve the attachment files to the web views showing mail, at
/// meron-media://mail/media/<key>. Set up once, the first time it's needed.
pub fn serve_media(core: &Rc<Core>) {
    thread_local!(static SERVING: Cell<bool> = const { Cell::new(false) });
    if SERVING.replace(true) {
        return;
    }
    let Some(context) = webkit::WebContext::default() else {
        return;
    };
    let core = core.clone();
    context.register_uri_scheme("meron-media", move |request| {
        let path = request
            .path()
            .map(|path| path.to_string())
            .unwrap_or_default();
        let (core, request) = (core.clone(), request.clone());
        glib::spawn_future_local(async move {
            let file = match path.strip_prefix("/media/") {
                Some(key) => core.fetch_media(key).await.ok(),
                None => None,
            };
            match file.and_then(|file| std::fs::read(file).ok()) {
                Some(data) => {
                    let (kind, _) =
                        gio::content_type_guess(Some(path.as_str()), Some(data.as_slice()));
                    let mime = gio::content_type_get_mime_type(&kind);
                    let length = data.len() as i64;
                    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(data));
                    request.finish(&stream, length, mime.as_deref());
                }
                None => {
                    let mut missing = glib::Error::new(
                        gio::IOErrorEnum::NotFound,
                        t("mobile.status.attachmentNotCached"),
                    );
                    request.finish_error(&mut missing);
                }
            }
        });
    });
}

/// What a list says of a conversation in `folder`, read from its messages
/// for one opened by its id alone, as from an event.
fn fill_in(thread: &mut Value, folder: &str, messages: &[Value]) {
    if thread["folder_role"].is_null()
        && let Some(here) = messages
            .iter()
            .find(|message| str_of(message, "folder_id") == folder)
    {
        thread["folder_role"] = here["folder_role"].clone();
    }
    if thread["starred"].is_null() {
        thread["starred"] = json!(messages.iter().any(|message| message["starred"] == true));
    }
    if thread["unread_count"].is_null() {
        let unread = messages.iter().filter(|message| message["unread"] == true);
        thread["unread_count"] = json!(unread.count());
    }
}

/// Where a conversation sits, which decides what archiving and deleting do.
#[derive(Clone, Copy)]
pub struct Place {
    /// Not for mail that's already archived, nor for local folders, which
    /// have no Archive.
    pub archivable: bool,
    /// In Trash, in Drafts, and in local folders, deleting is for good.
    pub delete_is_final: bool,
    /// Not for what is in Junk already, nor for what one writes.
    pub spammable: bool,
}

impl Place {
    /// Of a conversation in a list. None for feeds.
    pub fn in_list(thread: &Value) -> Option<Place> {
        let ids = MailThread::parse(&str_of(thread, "thread_id"))
            .filter(|_| !crate::is_feed_thread(thread))?;
        Some(Place::of(thread, &ids))
    }

    fn of(thread: &Value, ids: &MailThread) -> Place {
        let role = str_of(thread, "folder_role");
        let local = ids.account == "local";
        Place {
            archivable: !local && role != "archive",
            delete_is_final: local || role == "trash" || role == "drafts",
            spammable: !local && role != "junk" && role != "drafts",
        }
    }
}

/// Say in a bubble's head whom the message went to.
fn head_recipients(head: &gtk::Box, message: &Value) {
    let to = crate::addressed::recipients(message);
    if !to.is_empty() {
        let to = label(
            &tf("chat.toRecipients", &[("recipients", &to)]),
            &["caption", "dim-label"],
        );
        to.set_max_width_chars(40);
        head.append(&to);
    }
}

/// `draft` with the formatting `message` has, where it can be edited here, and
/// whether it has some that can't.
fn with_formatting(message: &Value, mut draft: Draft) -> (Draft, bool) {
    let html = str_of(message, "body_html");
    let mut formatted = crate::drafts::has_formatting(&html);
    if formatted && let Some(lines) = crate::rich::from_html(&html) {
        // All of it can be edited here.
        formatted = false;
        draft.body = crate::rich::plain(&lines);
        draft.rich = Some(lines);
    }
    (draft, formatted)
}

/// Does something with the message it is given.
pub type OnMessage = Rc<dyn Fn(&Value)>;

/// Shows the bubble of the message of an ID, or hides it.
pub type Reveal = Rc<dyn Fn(&str, bool)>;

/// The conversation a bubble is drawn in, for what its menu says and does.
#[derive(Clone, Default)]
pub struct Among {
    pub ids: Option<MailThread>,
    /// Its messages, as they are now.
    pub messages: std::rc::Weak<RefCell<Vec<Value>>>,
    /// Opens it in the editor, for a draft.
    pub edit: Option<Rc<dyn Fn()>>,
    /// Marks the message it is given as read, where that takes more than its
    /// own thread.
    pub read: Option<OnMessage>,
    /// Opens the message's thread, where it is drawn among those of others.
    pub open: Option<Rc<dyn Fn()>>,
    /// Shows a message's bubble or hides it, by its ID, until all are drawn
    /// again.
    pub reveal: Option<Reveal>,
}

/// Show the bubble of the message `id` among `rows`, or hide it.
pub fn reveal_row(rows: &[Drawn], id: &str, shown: bool) {
    let row = rows.iter().find(|(of, _)| of == id);
    if let Some(row) = row.and_then(|(_, row)| row.upgrade()) {
        // Stacked, its line goes with it.
        match row
            .parent()
            .filter(|_| row.has_css_class(crate::stack::STACKED))
        {
            Some(place) => place.set_visible(shown),
            None => row.set_visible(shown),
        }
    }
}

impl Among {
    /// `message` as it is by now.
    pub fn now(&self, message: &Value) -> Value {
        let messages = self.messages.upgrade();
        let now = messages.and_then(|messages| {
            let messages = messages.borrow();
            let mut all = messages.iter();
            all.find(|one| one["id"] == message["id"]).cloned()
        });
        now.unwrap_or_else(|| message.clone())
    }

    /// Say of `message` what was just asked, before the core has told.
    pub fn note(&self, message: &Value, change: impl Fn(&mut Value)) {
        if let Some(messages) = self.messages.upgrade() {
            let mut messages = messages.borrow_mut();
            let mut all = messages.iter_mut();
            if let Some(one) = all.find(|one| one["id"] == message["id"]) {
                change(one);
            }
        }
    }
}

/// The bubble's card: who wrote it and when, then the message, as text or in
/// `web` with its original formatting.
fn bubble_card(
    message: &Value,
    body: &gtk::Box,
    formatted: bool,
    details: &gtk::MenuButton,
    menu: Option<&gtk::MenuButton>,
) -> gtk::Box {
    let outgoing = message["outgoing"].as_bool().unwrap_or(false);
    let draft = str_of(message, "folder_role") == "drafts";
    let name = sender_name(message);
    let date = message["date"].as_i64().unwrap_or(0);
    let time = Local
        .timestamp_opt(date, 0)
        .single()
        .map(|when| super::region::time(when.time()))
        .unwrap_or_default();

    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    if outgoing {
        head_recipients(&head, message);
    } else {
        head.append(&label(&name, &["sender"]));
        // Others got it too: said, so a reply to all is thought of.
        if message["reply"]["all_adds_recipients"] == true {
            head_recipients(&head, message);
        }
    }
    head.append(details);
    if draft {
        head.append(&label(t("chat.draft"), &["caption-heading", "accent"]));
    }
    let when = label(&time, &["caption", "dim-label"]);
    when.set_hexpand(true);
    when.set_xalign(1.0);
    head.append(&when);
    if let Some(menu) = menu {
        head.append(menu);
    }

    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("bubble");
    card.add_css_class(if draft {
        "bubble-draft"
    } else if outgoing {
        "bubble-out"
    } else {
        "bubble-in"
    });
    card.append(&head);
    card.append(body);
    card.set_hexpand(formatted);
    card
}

/// Reply, reply all, forward and delete in a row under the conversation, for
/// who chose them instead of the box. Each is the conversation's own action,
/// in the pills at its top.
fn action_bar(actions: &gtk::Box, more: &gtk::Box) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("toolbar-pill");
    bar.set_halign(gtk::Align::Center);
    for (root, name, icon, text) in [
        (
            more,
            hotkeys::REPLY,
            "mail-reply-sender-symbolic",
            t("chat.actions.reply"),
        ),
        (
            more,
            hotkeys::REPLY_ALL,
            "mail-reply-all-symbolic",
            t("chat.actions.replyAll"),
        ),
        (
            more,
            hotkeys::FORWARD,
            "mail-forward-symbolic",
            t("chat.actions.forward"),
        ),
        (
            actions,
            hotkeys::DELETE,
            "user-trash-symbolic",
            t("buttons.delete"),
        ),
    ] {
        let Some(own) = hotkeys::named(root.upcast_ref(), name).and_downcast::<gtk::Button>()
        else {
            continue;
        };
        let button = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name(icon)
                    .label(text)
                    .build(),
            )
            .build();
        button.add_css_class("flat");
        if name == hotkeys::DELETE {
            button.add_css_class("error");
        }
        let shown = own.clone();
        let own = own.downgrade();
        button.connect_clicked(move |_| {
            if let Some(own) = own.upgrade() {
                own.emit_clicked();
            }
        });
        if name == hotkeys::REPLY_ALL {
            // It comes and goes with whom it would add.
            shown
                .bind_property("visible", &button, "visible")
                .sync_create()
                .build();
        }
        bar.append(&button);
    }
    bar
}

/// Whether a message sits in Drafts.
pub fn is_draft(message: &Value) -> bool {
    message["folder_role"].as_str() == Some("drafts")
}

pub(crate) fn body_label(text: &str) -> gtk::Label {
    let size = gtk::pango::AttrList::new();
    size.insert(gtk::pango::AttrFloat::new_scale(
        crate::prefs::message_scale(),
    ));
    let font = crate::prefs::message_font();
    if !font.is_empty() {
        size.insert(gtk::pango::AttrString::new_family(&font));
    }
    gtk::Label::builder()
        .attributes(&size)
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(64)
        .selectable(true)
        .build()
}

/// A plain body, its quoted tail (where the core found one) folded behind a
/// "•••" toggle, as in Meron.
pub(crate) fn plain_body(message: &Value, fold: &FoldBox, search: Option<&ThreadSearch>) {
    let body = str_of(message, "body");
    let body = body.trim_end();
    let links = message["body_links"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let id = str_of(message, "id");
    // Its text, which the conversation's search, if any, marks.
    let text = |stretch: &str, from: usize, quote: Option<&gtk::ToggleButton>| {
        let label = body_label("");
        let pieces = thread_search::pieces(stretch, from, &links);
        match search {
            Some(search) => search.add(&label, pieces, &id, fold, quote),
            None => label.set_markup(&thread_search::markup(&pieces, &[])),
        }
        label
    };
    let quote_start = message["body_quote_start"].as_u64().map(|at| at as usize);
    let Some((reply, quote)) = quote_start.and_then(|at| split_at_utf16(body, at)) else {
        let shown = if body.is_empty() {
            body_label(t("chat.noText"))
        } else {
            text(body, 0, None)
        };
        fold.set_content(&shown, || {});
        return;
    };
    let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
    column.append(&text(reply.trim_end(), 0, None));
    let toggle = gtk::ToggleButton::builder()
        .label("•••")
        .halign(gtk::Align::Start)
        .build();
    toggle.add_css_class("quote-toggle");
    let quote = text(quote, quote_start.unwrap_or_default(), Some(&toggle));
    let open = fold.fold().quote_is_open();
    quote.set_visible(open);
    toggle.set_active(open);
    toggle.set_tooltip_text(Some(if open {
        t("chat.hideQuotedText")
    } else {
        t("chat.showQuotedText")
    }));
    let weak = fold.downgrade();
    let shown = quote.clone();
    toggle.connect_toggled(move |toggle| {
        let Some(fold) = weak.upgrade() else { return };
        let open = toggle.is_active();
        toggle.set_tooltip_text(Some(if open {
            t("chat.hideQuotedText")
        } else {
            t("chat.showQuotedText")
        }));
        shown.set_visible(open);
        if open && !fold.fold().quote_is_open() {
            fold.quote_opened();
        } else if !open {
            fold.fold().close_quote();
            fold.refresh();
        }
    });
    column.append(&toggle);
    column.append(&quote);
    let closing = toggle.downgrade();
    fold.set_content(&column, move || {
        if let Some(toggle) = closing.upgrade() {
            toggle.set_active(false);
        }
    });
}

/// Whom the quick reply goes to, as in Meron: a plain reply keeps the Cc
/// and drops the other recipients, worth seeing before it goes out. The
/// line opens the full editor, where the addresses can be changed. When
/// Reply all would reach more people, it lists them instead, each to copy
/// in on this reply with a click, and the editor is one item further down:
/// Meron lists them on hover, which GNOME has no menus for. None when the
/// reply has nobody to go to.
fn recipients_line(
    reply: &Draft,
    extras: Vec<String>,
    added: Rc<RefCell<Vec<String>>>,
    full: gtk::Button,
    lock: &Rc<Lock>,
) -> Option<(gtk::Widget, Rc<dyn Fn()>)> {
    if reply.to.trim().is_empty() {
        return None;
    }
    let shown = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["caption", "dim-label"])
        .build();
    let (to, cc) = (reply.to.clone(), reply.cc.clone());
    let show = {
        let (shown, added, lock) = (shown.clone(), added.clone(), lock.clone());
        move || {
            lock.rerouted();
            let cc = crate::compose::cc_with(&cc, &added.borrow());
            let mut markup = format!(
                "<b>{}</b> {}",
                glib::markup_escape_text(t("composer.fields.to")),
                glib::markup_escape_text(&crate::compose::summarize_addresses(&to))
            );
            if !cc.is_empty() {
                markup.push_str(&format!(
                    "  <b>{}</b> {}",
                    glib::markup_escape_text(t("composer.fields.cc")),
                    glib::markup_escape_text(&crate::compose::summarize_addresses(&cc))
                ));
            }
            shown.set_markup(&markup);
            // Everyone, spelled out.
            shown.set_tooltip_text(Some(&crate::compose::cc_with(&to, &[cc])));
        }
    };
    show();
    if extras.is_empty() {
        let button = gtk::Button::builder().child(&shown).build();
        button.add_css_class("flat");
        button.add_css_class("recipients");
        button.connect_clicked(move |_| {
            if full.is_sensitive() {
                full.emit_clicked();
            }
        });
        // Nobody to copy in, so nothing to forget.
        return Some((button.upcast(), Rc::new(|| {})));
    }
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let popover = gtk::Popover::builder()
        .child(&list)
        .has_arrow(false)
        .build();
    let button = gtk::MenuButton::builder()
        .child(&shown)
        .popover(&popover)
        .direction(gtk::ArrowType::Up)
        .tooltip_text(t("chat.recipients"))
        .build();
    button.add_css_class("flat");
    button.add_css_class("recipients");
    let item = |child: &gtk::Widget| {
        let item = gtk::Button::builder().child(child).build();
        item.add_css_class("flat");
        list.append(&item);
        item
    };
    let mut copies = Vec::new();
    for entry in extras {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let cc = label(t("composer.fields.cc"), &["dim-label"]);
        cc.add_css_class("heading");
        row.append(&cc);
        row.append(&label(&crate::compose::address_name(&entry), &[]));
        let copy = item(row.upcast_ref());
        copy.set_tooltip_text(Some(&entry));
        let (added, show, menu) = (added.clone(), show.clone(), popover.downgrade());
        copy.connect_clicked(move |copy| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
            copy.set_visible(false);
            added.borrow_mut().push(entry.clone());
            show();
        });
        copies.push(copy);
    }
    list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let edit = item(
        adw::ButtonContent::builder()
            .icon_name("view-fullscreen-symbolic")
            .label(t("composer.actions.openFullEditor"))
            .halign(gtk::Align::Start)
            .build()
            .upcast_ref(),
    );
    let menu = popover.downgrade();
    edit.connect_clicked(move |_| {
        if let Some(menu) = menu.upgrade() {
            menu.popdown();
        }
        if full.is_sensitive() {
            full.emit_clicked();
        }
    });
    // Forgets whom this reply copied in, offering them again.
    let plain_again: Rc<dyn Fn()> = Rc::new(move || {
        added.borrow_mut().clear();
        for copy in &copies {
            copy.set_visible(true);
        }
        show();
    });
    Some((button.upcast(), plain_again))
}

/// `text` cut at `at`, counted in UTF-16 units as the core gives quote
/// offsets; None where that is not inside it.
pub(crate) fn split_at_utf16(text: &str, at: usize) -> Option<(&str, &str)> {
    thread_search::byte_at_utf16(text, at)
        .filter(|&index| index > 0 && index < text.len())
        .map(|index| text.split_at(index))
}

/// How many messages a conversation has, and who wrote them.
fn taking_part(messages: &[Value]) -> String {
    let mut people: Vec<String> = Vec::new();
    for message in messages {
        // A reply just sent from here has no name yet.
        let name = sender_name(message);
        if !name.is_empty() && !people.contains(&name) {
            people.push(name);
        }
    }
    let count = tf("chat.messagesCount", &[("count", &messages.len())]);
    format!("{count} · {}", people.join(", "))
}

/// Who wrote `message`, unless it is one's own. Some services send for many
/// people from one address (GitHub notifications), so the name counts too.
fn other_writer(message: &Value) -> Option<(String, String)> {
    (message["outgoing"] != true).then(|| {
        let address = str_of(message, "from_addr").trim().to_lowercase();
        (address, str_of(message, "from_name").trim().to_string())
    })
}

/// Whether more than one other person wrote in a conversation.
fn several_wrote(messages: &[Value]) -> bool {
    let mut writers = messages.iter().filter_map(other_writer);
    let first = writers.next();
    writers.any(|writer| Some(&writer) != first.as_ref())
}

pub fn sender_name(message: &Value) -> String {
    let name = str_of(message, "from_name");
    if name.is_empty() {
        str_of(message, "from_addr")
    } else {
        name
    }
}

/// A conversation's column, as wide as its pane, as in Meron: its bubbles keep
/// their lines short themselves (see side.rs).
pub fn conversation_column(child: &impl IsA<gtk::Widget>) -> crate::readable::Readable {
    let column = crate::readable::Readable::new(child, i32::MAX);
    column.add_css_class("conversation");
    column
}

fn round_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tooltip));
    button.add_css_class("flat");
    button.add_css_class("circular");
    button
}

/// The least an HTML body of only text is wide, as in Meron.
const LEAST_WIDTH: i32 = 232;

/// How tall a mail's web view gets at most: one of more of the screen's own
/// pixels than graphics drivers have pictures for stays blank.
pub fn tallest(web: &webkit::WebView) -> i32 {
    const PIXELS: i32 = 16_384;
    PIXELS / web.scale_factor().max(1)
}

/// The view is as tall as its page, so the page has no scrollbar of its own
/// beside its text, as in Meron: what it measures short is only a margin.
/// Long lines in a `<details>` stay within it: its bubble would grow wide as
/// it is opened (see make_room).
const WHOLE_PAGE_CSS: &str = "
html:not(.meron-tall) { overflow-y: hidden !important; }
html:not(.meron-tall) body { height: auto !important; max-height: none !important; }
details { overflow-wrap: anywhere; }
details pre { overflow-x: auto !important; max-width: 100% !important; box-sizing: border-box; }
";

/// Sizes a mail's web view to its page, which it doesn't grow with by itself.
/// It measures what the page shows rather than how far it scrolls, which is
/// never less than the view's own height: so the view shrinks again when the
/// quote closes.
fn fit_page_height(web: &webkit::WebView) {
    make_room(web);
    let sized = web.clone();
    web.evaluate_javascript(
        PAGE_HEIGHT_SCRIPT,
        None,
        None,
        None::<&gio::Cancellable>,
        move |height| {
            let height = height.map(|value| value.to_int32()).unwrap_or(480);
            let height = (f64::from(height) * sized.zoom_level()).ceil() as i32;
            let tallest = tallest(&sized);
            sized.set_size_request(-1, height.clamp(40, tallest));
            // The rest is reached by scrolling the page itself, which is back
            // at its top once it all fits.
            sized.evaluate_javascript(
                &format!(
                    "document.documentElement.classList.toggle('meron-tall', {}) || scrollTo(0, 0)",
                    height > tallest
                ),
                None,
                None,
                None::<&gio::Cancellable>,
                |_| {},
            );
        },
    );
}

/// Lets the bubble of a page wider than its view, as newsletters are laid
/// out, reach over the free space beside it.
fn make_room(web: &webkit::WebView) {
    const MISSING: &str = "(() => {
      const page = document.documentElement;
      return page.clientWidth ? page.scrollWidth - page.clientWidth : 0;
    })()";
    let sized = web.clone();
    web.evaluate_javascript(
        MISSING,
        None,
        None,
        None::<&gio::Cancellable>,
        move |missing| {
            let missing = missing.map_or(0.0, |missing| missing.to_double());
            let side = sized.ancestor(Side::static_type()).and_downcast::<Side>();
            if let Some(side) = side.filter(|_| missing > 0.0)
                && let Some(bubble) = side.first_child()
            {
                side.make_room(bubble.width() + (missing * sized.zoom_level()).ceil() as i32);
            }
        },
    );
}

/// Sizes a mail's web view to its page, and its bubble to be as wide as its
/// text. Not as the page's width changes: what it is laid out by may change
/// with that, and the two would go on answering each other.
fn fit_page(web: &webkit::WebView) {
    let sized = web.clone();
    web.evaluate_javascript(
        TEXT_WIDTH_SCRIPT,
        None,
        None,
        None::<&gio::Cancellable>,
        move |width| {
            let width = width.map(|value| value.to_int32()).unwrap_or(0);
            if let Some(fold) = sized.parent().and_downcast::<FoldBox>() {
                let width = (f64::from(width) * sized.zoom_level()).ceil() as i32;
                fold.set_wanted((width > 0).then(|| width.max(LEAST_WIDTH)));
            }
        },
    );
    fit_page_height(web);
}

fn run_in_page(content: &webkit::UserContentManager, script: &str) {
    content.add_script(&webkit::UserScript::new(
        script,
        webkit::UserContentInjectedFrames::TopFrame,
        webkit::UserScriptInjectionTime::End,
        &[],
        &[],
    ));
}

/// Tells of a page's width as it changes, and with it how tall its text is:
/// the page may load before it has a place, and its pane may be resized.
const WIDTH_SCRIPT: &str = r#"(() => {
  let width = document.documentElement.clientWidth;
  window.addEventListener('resize', () => {
    const now = document.documentElement.clientWidth;
    if (now === width) return;
    width = now;
    window.webkit.messageHandlers.meronWidth.postMessage(true);
  });
})()"#;

/// Shrinks the parts of a mail too wide for its page until they fit, now and
/// as the page's width changes, as Meron does: the outermost part that sticks
/// out, so what already fits keeps its size.
const FIT_WIDE_SCRIPT: &str = r#"(() => {
  const fitted = new Map();
  const blocks = new Set(['block', 'table', 'flow-root', 'flex', 'grid']);
  const find = (parent, limit) => {
    // A flex or grid item is sized by what it is in: look inside it instead.
    const placed = /\b(?:flex|grid)\b/.test(getComputedStyle(parent).display);
    for (const child of parent.children) {
      if (fitted.has(child)) continue;
      const box = child.getBoundingClientRect();
      const sticksOut = box.right > limit + 1;
      if (!sticksOut && child.scrollWidth <= child.clientWidth + 1) continue;
      const style = getComputedStyle(child);
      if (!sticksOut && style.overflowX !== 'visible') continue;
      if (sticksOut && !placed && blocks.has(style.display) && style.float === 'none'
          && (style.position === 'static' || style.position === 'relative')) {
        const side = (name) => Math.max(0, parseFloat(style[name]) || 0);
        fitted.set(child, Math.max(child.scrollWidth, child.offsetWidth)
          + side('marginLeft') + side('marginRight'));
      } else {
        find(child, limit);
      }
    }
  };
  const fit = () => {
    const page = document.documentElement.clientWidth;
    if (!document.body || !page) return;
    find(document.body, page);
    for (const [part, natural] of fitted) {
      const parent = part.parentElement;
      if (!parent) continue;
      const style = getComputedStyle(parent);
      const room = Math.min(parent.clientWidth, page - parent.getBoundingClientRect().left)
        - (parseFloat(style.paddingLeft) || 0) - (parseFloat(style.paddingRight) || 0);
      if (!(room > 0 && natural > 0)) continue;
      if (room < natural) part.style.setProperty('zoom', String(room / natural));
      else part.style.removeProperty('zoom');
    }
  };
  fit();
  window.addEventListener('load', fit);
  window.addEventListener('resize', fit);
  document.addEventListener('toggle', fit, true);
})()"#;

/// How wide a page of only text would be with each paragraph on one line, as
/// in Meron; none for one with parts laid out by the width they are given, or
/// shrunk to it (FIT_WIDE_SCRIPT).
const TEXT_WIDTH_SCRIPT: &str = r#"(() => {
  const body = document.body;
  if (!body || document.querySelector(
    'table, img, video, iframe, svg, pre, [width], [style*="width"]')) return 0;
  // One in a closed quote has no say.
  for (const part of document.querySelectorAll('[style*="zoom"]')) {
    if (part.getClientRects().length > 0) return 0;
  }
  const page = document.documentElement;
  const kept = [];
  const set = (part, name, value) => {
    kept.push([part, name, part.style.getPropertyValue(name), part.style.getPropertyPriority(name)]);
    part.style.setProperty(name, value, 'important');
  };
  // What is around the text. The body is wider than its page both times, so
  // what centers it adds nothing.
  const around = () => {
    const look = getComputedStyle(body);
    return ['marginLeft', 'marginRight', 'paddingLeft', 'paddingRight']
      .reduce((sum, name) => sum + (parseFloat(look[name]) || 0), 0);
  };
  set(body, 'max-width', 'none');
  set(page, 'width', '1000px');
  set(body, 'width', '4000px');
  const wide = around();
  set(page, 'width', '0');
  set(body, 'width', 'max-content');
  const fixed = around();
  const look = getComputedStyle(body);
  const text = body.getBoundingClientRect().width
    + (parseFloat(look.marginLeft) || 0) + (parseFloat(look.marginRight) || 0);
  for (const [part, name, value, priority] of kept.reverse()) {
    if (value) part.style.setProperty(name, value, priority);
    else part.style.removeProperty(name);
  }
  // Room given as a share of the page grows with it.
  const share = Math.min(0.8, Math.max(0, (wide - fixed) / 1000));
  return Math.ceil(text / (1 - share));
})()"#;

/// How far down what a page shows reaches. What a closed `<details>` holds is
/// not shown, but WebKit tells its place as if it were.
pub const PAGE_HEIGHT_SCRIPT: &str = r#"(() => {
  const body = document.body;
  if (!body) return document.documentElement.scrollHeight;
  const text = document.createRange();
  // A part may stick out below the one it is in, as a floated picture does,
  // unless that one cuts it off.
  const lowest = (parent) => {
    const closed = parent.localName === 'details' && !parent.open;
    const summary = closed && parent.querySelector(':scope > summary');
    let low = -Infinity;
    for (const part of closed ? (summary ? [summary] : []) : parent.childNodes) {
      if (part.nodeType === Node.TEXT_NODE) {
        text.selectNodeContents(part);
        const box = text.getBoundingClientRect();
        if (box.height > 0) low = Math.max(low, box.bottom);
        continue;
      }
      if (part.nodeType !== Node.ELEMENT_NODE) continue;
      const look = getComputedStyle(part);
      if (look.display === 'none' || look.position === 'fixed') continue;
      const box = part.getBoundingClientRect();
      if (box.height > 0) low = Math.max(low, box.bottom);
      if (look.overflowY === 'visible') low = Math.max(low, lowest(part));
    }
    return low;
  };
  const style = getComputedStyle(body);
  const end = Math.max(lowest(body), body.getBoundingClientRect().top)
    + (parseFloat(style.paddingBottom) || 0) + (parseFloat(style.marginBottom) || 0);
  return Math.ceil(end + window.scrollY);
})()"#;

/// Tells when a `<details>` opens or closes, and the page is as tall as what
/// it shows then; and whether the reader did that, not the mail as it loads or
/// the search.
const TOGGLE_SCRIPT: &str = r#"(() => {
  let clicked = null;
  document.addEventListener('click', (event) => {
    const part = event.target;
    const summary = part.closest && part.closest('summary');
    // One without a summary has WebKit's own, a click on which is on itself.
    clicked = summary ? summary.parentElement : part.localName === 'details' ? part : null;
  }, true);
  document.addEventListener('toggle', (event) => {
    const part = event.target;
    const how = part !== clicked ? '' : part.open ? 'opened' : 'closed';
    if (part === clicked) clicked = null;
    window.webkit.messageHandlers.meronToggle.postMessage(how);
  }, true);
})()"#;

/// Folds the quoted tail the core marked in a mail's page behind a "•••"
/// toggle, as in Meron, and tells `fold` when the reader opens it, or moves
/// keyboard focus below the fold.
fn fold_quote_in_page(content: &webkit::UserContentManager, web: &webkit::WebView, fold: &FoldBox) {
    let open = fold.fold().quote_is_open();
    content.add_style_sheet(&webkit::UserStyleSheet::new(
        QUOTE_FOLD_CSS,
        webkit::UserContentInjectedFrames::TopFrame,
        webkit::UserStyleLevel::User,
        &[],
        &[],
    ));
    content.add_script(&webkit::UserScript::new(
        &QUOTE_FOLD_SCRIPT
            .replace("OPEN", if open { "true" } else { "false" })
            .replace("HIDE_QUOTED", &json!(t("chat.hideQuotedText")).to_string())
            .replace("SHOW_QUOTED", &json!(t("chat.showQuotedText")).to_string()),
        webkit::UserContentInjectedFrames::TopFrame,
        webkit::UserScriptInjectionTime::End,
        &[],
        &[],
    ));
    content.register_script_message_handler("meronQuote", None);
    content.register_script_message_handler("meronFocus", None);
    let (weak, page) = (fold.downgrade(), web.downgrade());
    content.connect_script_message_received(Some("meronQuote"), move |_, value| {
        let (Some(fold), Some(page)) = (weak.upgrade(), page.upgrade()) else {
            return;
        };
        if value.to_boolean() {
            fold.quote_opened();
        } else {
            fold.fold().close_quote();
            fold.refresh();
        }
        fit_page(&page);
    });
    let (weak, page) = (fold.downgrade(), web.downgrade());
    content.connect_script_message_received(Some("meronFocus"), move |_, value| {
        if let Some(fold) = weak.upgrade() {
            let zoom = page.upgrade().map_or(1.0, |page| page.zoom_level());
            fold.focused_at(value.to_double() * zoom);
        }
    });
}

/// Light mail turned dark, its pictures turned back to their own colors.
const DARK_BODY_CSS: &str = "
html:not(.meron-dark) { background: #fff; filter: invert(0.88) hue-rotate(180deg); }
html:not(.meron-dark) :is(img, video, picture, svg) { filter: invert(1) hue-rotate(180deg); }
";

/// Leaves a mail as it is where most of it is on a dark ground of its own.
const DARK_ALREADY_SCRIPT: &str = r#"(() => {
  const body = document.body;
  if (!body) return;
  const page = body.getBoundingClientRect();
  const size = page.width * page.height;
  let ground = null;
  const look = (part, depth) => {
    const [r, g, b, a = 1] = (getComputedStyle(part).backgroundColor.match(/[\d.]+/g) || [])
      .map(Number);
    if (a > 0.5) ground = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if (depth > 20) return;
    for (const child of part.children) {
      const box = child.getBoundingClientRect();
      if (box.width * box.height > size * 0.7) return look(child, depth + 1);
    }
  };
  look(body, 0);
  if (ground !== null && ground < 80) document.documentElement.classList.add('meron-dark');
})()"#;

const QUOTE_FOLD_CSS: &str = "
.meron-quote-folded [data-meron-quote] { display: none !important; }
.meron-quote-toggle {
  display: block; margin: 6px 0; padding: 0; width: 28px; height: 14px;
  border-radius: 999px; border: 1px solid rgba(127, 127, 127, 0.5);
  background: rgba(127, 127, 127, 0.12); color: inherit; cursor: pointer;
  font: bold 10px/12px sans-serif;
}
.meron-quote-toggle::before { content: '\\2022\\2022\\2022'; letter-spacing: 1px; }
";

// The dots are drawn by the style sheet, so the page's text has none.
const QUOTE_FOLD_SCRIPT: &str = "
(function () {
  var root = document.documentElement;
  var first = document.querySelector('[data-meron-quote]');
  if (first && first.parentNode) {
    var toggle = document.createElement('button');
    toggle.type = 'button';
    toggle.className = 'meron-quote-toggle';
    first.parentNode.insertBefore(toggle, first);
    var apply = function (open) {
      root.classList.toggle('meron-quote-folded', !open);
      toggle.setAttribute('aria-expanded', open ? 'true' : 'false');
      toggle.title = open ? HIDE_QUOTED : SHOW_QUOTED;
    };
    toggle.addEventListener('click', function (event) {
      event.preventDefault();
      var open = root.classList.contains('meron-quote-folded');
      apply(open);
      window.webkit.messageHandlers.meronQuote.postMessage(open);
    });
    window.meronCloseQuote = function () { apply(false); };
    apply(OPEN);
  }
  document.addEventListener('focusin', function (event) {
    var target = event.target;
    if (target && target.getBoundingClientRect) {
      window.webkit.messageHandlers.meronFocus.postMessage(target.getBoundingClientRect().bottom + window.scrollY);
    }
  });
})();
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_wrote_only_when_two_others_did() {
        let from = |name: &str, address: &str, outgoing: bool| json!({ "from_name": name, "from_addr": address, "outgoing": outgoing });
        let ann = from("Ann", "ann@example.org", false);
        let me = from("Me", "me@example.org", true);
        assert!(!several_wrote(&[]));
        assert!(!several_wrote(&[
            ann.clone(),
            me.clone(),
            from("Ann", "Ann@example.org", false)
        ]));
        assert!(several_wrote(&[
            ann.clone(),
            me,
            from("Bo", "bo@example.org", false)
        ]));
        assert!(several_wrote(&[ann, from("Bo", "ann@example.org", false)]));
    }

    #[test]
    fn a_conversation_opened_by_its_id_is_where_its_folder_is() {
        let messages = [
            json!({ "folder_id": "INBOX", "folder_role": "inbox", "unread": false }),
            json!({ "folder_id": "Trash", "folder_role": "trash", "unread": true, "starred": true }),
        ];
        let mut thread = json!({ "thread_id": "a#Trash#7" });
        fill_in(&mut thread, "Trash", &messages);
        assert_eq!(thread["folder_role"], "trash");
        assert_eq!(thread["starred"], true);
        assert_eq!(thread["unread_count"], 1);
        // What a list said stands.
        let mut listed = json!({ "folder_role": "inbox", "starred": false, "unread_count": 0 });
        let same = listed.clone();
        fill_in(&mut listed, "Trash", &messages);
        assert_eq!(listed, same);
    }

    #[test]
    fn thread_ids_are_read_and_written_back() {
        for (id, folder, key) in [
            ("a@example.org#INBOX#t.dG9waWM", "INBOX", "topic"),
            ("a@example.org#C#Notes#t.dG9waWM", "C#Notes", "topic"),
            ("a@example.org#INBOX#42", "INBOX", "uid:42"),
        ] {
            let ids = MailThread::parse(id).unwrap();
            assert_eq!((ids.folder.as_str(), ids.key.as_str()), (folder, key));
            assert_eq!(ids.thread_id(), id);
        }
        for wrong in ["", "a#b", "a#b#x", "a#b#t.%"] {
            assert!(MailThread::parse(wrong).is_none());
        }
    }
}
