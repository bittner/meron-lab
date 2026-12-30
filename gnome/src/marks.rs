//! What is being marked read, starred or muted, or taken out of its folder,
//! shown so before the servers agree. What the store has is kept as it is,
//! with when it was asked for; what was marked since is laid over it, in the
//! order it was asked.

use super::boards::{ColumnSpec, same_folder};
use super::str_of;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

/// What a conversation is marked as, where it stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Read(bool),
    Star(bool),
    /// Whether its new mail stays quiet.
    Mute(bool),
}

#[derive(Clone, Debug)]
enum What {
    /// All of a folder is read, but for the accounts that refused.
    Folder(ColumnSpec, Vec<String>),
    /// One conversation or feed, as it was listed.
    Thread(Value, Mark),
    /// One conversation leaves its folder: archived, moved or deleted.
    Leaving(Value),
    /// One message leaves its conversation, which stays.
    Removing(Value),
}

impl What {
    /// Whether one has to be written before the other: written at once, the
    /// core could find nothing to undo yet.
    fn meets(&self, other: &What, accounts: &[Value]) -> bool {
        match (self, other) {
            (What::Folder(..), What::Folder(..)) => false,
            (What::Folder(spec, _), What::Thread(thread, Mark::Read(_)))
            | (What::Thread(thread, Mark::Read(_)), What::Folder(spec, _)) => {
                spec.covers(thread, accounts)
            }
            (What::Thread(one, mark), What::Thread(another, then)) => {
                std::mem::discriminant(mark) == std::mem::discriminant(then)
                    && same_conversation(one, another)
            }
            // One at a time for each account: many asked for at once would
            // each open a connection, which servers refuse past a few.
            (
                What::Leaving(one) | What::Removing(one),
                What::Leaving(another) | What::Removing(another),
            ) => one["account_id"] == another["account_id"],
            (What::Leaving(one) | What::Removing(one), What::Thread(another, _))
            | (What::Thread(another, _), What::Leaving(one) | What::Removing(one)) => {
                same_conversation(one, another)
            }
            (What::Leaving(thread), What::Folder(spec, _))
            | (What::Folder(spec, _), What::Leaving(thread)) => spec.covers(thread, accounts),
            _ => false,
        }
    }
}

/// Whether they are one conversation, though listed in two folders: one is
/// read in all of them. A message of its own is known by its folder.
fn same_conversation(one: &Value, another: &Value) -> bool {
    let (id, other) = (str_of(one, "thread_id"), str_of(another, "thread_id"));
    let key = |id: &str| {
        let (_, key) = id.rsplit_once('#')?;
        key.starts_with("t.").then(|| key.to_string())
    };
    id == other
        || (one["account_id"] == another["account_id"]
            && key(&id).is_some_and(|key_of| key(&other) == Some(key_of)))
}

struct Entry {
    ticket: u64,
    what: What,
    /// When the server agreed. None while it is asked.
    ended: Option<u64>,
}

/// How many that ended are remembered, for what was asked for before: more than
/// are picked at once.
const REMEMBERED: usize = 5000;

#[derive(Default)]
pub struct Marks {
    clock: Cell<u64>,
    all: RefCell<Vec<Entry>>,
}

impl Marks {
    /// The time now, to keep with what the store is asked for.
    pub fn now(&self) -> u64 {
        self.clock.get()
    }

    fn tick(&self) -> u64 {
        self.clock.set(self.clock.get() + 1);
        self.clock.get()
    }

    fn begin(&self, what: What) -> u64 {
        let ticket = self.tick();
        self.all.borrow_mut().push(Entry {
            ticket,
            what,
            ended: None,
        });
        ticket
    }

    pub fn begin_folder(&self, spec: &ColumnSpec) -> u64 {
        self.begin(What::Folder(spec.clone(), Vec::new()))
    }

    pub fn begin_thread(&self, thread: &Value, mark: Mark) -> u64 {
        // Read as one, each of the feeds is.
        if mark == Mark::Read(true) && thread["all_feeds"] == true {
            return self.begin_folder(&scope(thread));
        }
        self.begin(What::Thread(thread.clone(), mark))
    }

    pub fn begin_leaving(&self, thread: &Value) -> u64 {
        self.begin(What::Leaving(thread.clone()))
    }

    /// Whether the conversation `id` is on its way out of its folder.
    pub fn is_leaving(&self, id: &str) -> bool {
        self.gone_since(None).contains(id)
    }

    /// Whether mail is on its way out of a folder, be it one message.
    pub fn any_leaving(&self) -> bool {
        self.leaving_count() > 0
    }

    pub fn leaving_count(&self) -> usize {
        let leaves = |entry: &&Entry| {
            entry.ended.is_none() && matches!(entry.what, What::Leaving(_) | What::Removing(_))
        };
        self.all.borrow().iter().filter(leaves).count()
    }

    /// The same as `begin_leaving` for one message, with its `account_id` and
    /// `thread_id`.
    pub fn begin_removing(&self, message: &Value) -> u64 {
        self.begin(What::Removing(message.clone()))
    }

    /// Whether the message `id` is on its way out of its conversation.
    pub fn is_removing(&self, id: &str) -> bool {
        self.removed_since(None).contains(id)
    }

    /// Take off `messages`, asked for at `since`, what was removed since.
    pub fn drop_removed(&self, messages: &mut Vec<Value>, since: u64) {
        let gone = self.removed_since(Some(since));
        if !gone.is_empty() {
            messages.retain(|message| !gone.contains(&str_of(message, "id")));
        }
    }

    /// Take out of `held` the messages that were to be removed and stay after
    /// all.
    pub fn take_refused(&self, held: &mut Vec<Value>) -> Vec<Value> {
        let gone = self.removed_since(Some(0));
        let (stay, back) = std::mem::take(held)
            .into_iter()
            .partition(|message| gone.contains(&str_of(message, "id")));
        *held = stay;
        back
    }

    fn removed_since(&self, since: Option<u64>) -> HashSet<String> {
        self.ids_since(since, |what| match what {
            What::Removing(message) => Some(str_of(message, "id")),
            _ => None,
        })
    }

    fn gone_since(&self, since: Option<u64>) -> HashSet<String> {
        self.ids_since(since, |what| match what {
            What::Leaving(thread) => Some(str_of(thread, "thread_id")),
            _ => None,
        })
    }

    /// Those not ended yet, and with `since` those that ended after it, by
    /// what `id` calls them.
    fn ids_since(
        &self,
        since: Option<u64>,
        id: impl Fn(&What) -> Option<String>,
    ) -> HashSet<String> {
        let all = self.all.borrow();
        all.iter()
            .filter(|entry| match (entry.ended, since) {
                (None, _) => true,
                (Some(ended), Some(since)) => ended > since,
                (Some(_), None) => false,
            })
            .filter_map(|entry| id(&entry.what))
            .collect()
    }

    /// Take off `threads`, asked for at `since`, what has left since.
    pub fn drop_gone(&self, threads: &mut Vec<Value>, since: u64) {
        let gone = self.gone_since(Some(since));
        if !gone.is_empty() {
            threads.retain(|thread| !gone.contains(&str_of(thread, "thread_id")));
        }
    }

    /// The server answered, and `took` it or not.
    pub fn end(&self, ticket: u64, took: bool) {
        let now = self.tick();
        let mut all = self.all.borrow_mut();
        if took {
            for entry in all.iter_mut().filter(|entry| entry.ticket == ticket) {
                entry.ended = Some(now);
            }
        } else {
            all.retain(|entry| entry.ticket != ticket);
        }
        let ended = all.iter().filter(|entry| entry.ended.is_some()).count();
        let mut over = ended.saturating_sub(REMEMBERED);
        all.retain(|entry| {
            let goes = over > 0 && entry.ended.is_some();
            over -= usize::from(goes);
            !goes
        });
    }

    /// The server took a folder of every account, but for some `accounts`.
    pub fn end_but(&self, ticket: u64, accounts: Vec<String>) {
        for entry in self.all.borrow_mut().iter_mut() {
            if let What::Folder(_, but) = &mut entry.what
                && entry.ticket == ticket
            {
                but.extend(accounts.iter().cloned());
            }
        }
        self.end(ticket, true);
    }

    /// Whether the servers answered for all of them.
    pub fn is_settled(&self) -> bool {
        self.all.borrow().iter().all(|entry| entry.ended.is_some())
    }

    /// Whether `ticket` has to wait for one before it.
    pub fn waits(&self, ticket: u64, accounts: &[Value]) -> bool {
        let all = self.all.borrow();
        let Some(mine) = all.iter().find(|entry| entry.ticket == ticket) else {
            return false;
        };
        all.iter().any(|entry| {
            entry.ticket < ticket && entry.ended.is_none() && entry.what.meets(&mine.what, accounts)
        })
    }

    /// Have `threads`, asked for at `since`, look as they were marked. All of
    /// an account's feeds as one count what its feeds do.
    pub fn show(&self, threads: &mut [Value], since: u64, accounts: &[Value]) {
        self.show_each(threads, |_| since, accounts);
    }

    /// `shown` as it is to look now: what `stored` has of it, marked, without
    /// what is leaving. A mark that was refused is gone from it.
    pub fn shown_again(&self, shown: &[Value], stored: &Stored, accounts: &[Value]) -> Vec<Value> {
        let kept: HashMap<String, usize> = stored
            .0
            .iter()
            .enumerate()
            .map(|(at, (row, _))| (row_key(row), at))
            .collect();
        let (mut rows, asked): (Vec<Value>, Vec<u64>) = shown
            .iter()
            .map(|row| match kept.get(&row_key(row)) {
                Some(at) => stored.0[*at].clone(),
                None => (row.clone(), self.now()),
            })
            .unzip();
        self.show_each(&mut rows, |at| asked[at], accounts);
        let leaving = self.gone_since(None);
        rows.retain(|row| !leaving.contains(&str_of(row, "thread_id")));
        rows
    }

    /// The same, with each row asked for at a time of its own.
    fn show_each(&self, threads: &mut [Value], since: impl Fn(usize) -> u64, accounts: &[Value]) {
        let all = self.all.borrow();
        if all.is_empty() {
            return;
        }
        let mut changed: Vec<(Value, u64, u64)> = Vec::new();
        let mut settled: Vec<usize> = Vec::new();
        for (at, thread) in threads.iter_mut().enumerate() {
            let before = unread_of(thread);
            let mut now = before;
            let mut touched = false;
            for what in after(&all, since(at)) {
                match what {
                    What::Folder(spec, but) if reads(spec, but, thread, accounts) => {
                        (now, touched) = (0, true);
                    }
                    What::Thread(one, mark) if one["thread_id"] == thread["thread_id"] => {
                        match mark {
                            Mark::Read(true) => (now, touched) = (0, true),
                            // Only its newest message is.
                            Mark::Read(false) => (now, touched) = (now.max(1), true),
                            // A feed has none of its own, but its posts'.
                            Mark::Star(on) if thread["feed_url"].is_string() => {
                                thread["has_starred_items"] = json!(on);
                            }
                            Mark::Star(on) => thread["starred"] = json!(on),
                            Mark::Mute(on) => thread["muted"] = json!(on),
                        }
                    }
                    _ => {}
                }
            }
            if touched {
                settled.push(at);
            }
            if now != before {
                thread["unread_count"] = json!(now);
                if thread["all_feeds"] != true {
                    changed.push((thread.clone(), before, now));
                }
            }
        }
        for (at, one) in threads.iter_mut().enumerate() {
            if one["all_feeds"] != true || settled.contains(&at) {
                continue;
            }
            let scope = scope(one);
            for (feed, before, now) in &changed {
                if scope.covers(feed, accounts) {
                    one["unread_count"] = json!((unread_of(one) + now).saturating_sub(*before));
                }
            }
        }
    }

    /// What a folder counts unread, that counted `unread` as asked for at
    /// `since`. `folder` has its account, id and role, as a row does.
    pub fn count(&self, folder: &Value, unread: u64, since: u64, accounts: &[Value]) -> u64 {
        let of = ColumnSpec::new(&str_of(folder, "account_id"), &str_of(folder, "folder_id"));
        let role = str_of(folder, "folder_role");
        let holds = |thread: &Value| {
            of.covers(thread, accounts)
                || (!role.is_empty()
                    && role != "folder"
                    && thread["account_id"] == folder["account_id"]
                    && str_of(thread, "folder_role") == role)
        };
        let all = self.all.borrow();
        let mut unread = unread;
        for what in after(&all, since) {
            match what {
                What::Folder(spec, but) if reads(spec, but, folder, accounts) => unread = 0,
                What::Thread(thread, Mark::Read(seen)) if holds(thread) => {
                    let before = unread_of(thread);
                    let now = if *seen { 0 } else { before.max(1) };
                    unread = (unread + now).saturating_sub(before);
                }
                What::Leaving(thread) if holds(thread) => {
                    unread = unread.saturating_sub(unread_of(thread));
                }
                _ => {}
            }
        }
        unread
    }

    /// Have `folders` of `account`, listed at `since`, count so.
    pub fn count_folders(
        &self,
        account: &str,
        folders: &mut [Value],
        since: u64,
        accounts: &[Value],
    ) {
        for folder in folders {
            let row = json!({
                "account_id": account,
                "folder_id": folder_id(folder),
                "folder_role": folder["role"],
            });
            let stored = folder["unread"].as_u64().unwrap_or(0);
            let now = self.count(&row, stored, since, accounts);
            if now != stored {
                folder["unread"] = json!(now);
            }
        }
    }
}

/// The rows of a list as the store had them, and when each was asked for.
#[derive(Default)]
pub struct Stored(Vec<(Value, u64)>);

impl Stored {
    /// Keep the rows read at `since`: all there are, or with `more` those of
    /// one more page.
    pub fn keep(&mut self, rows: &[Value], since: u64, more: bool) {
        if !more {
            self.0.clear();
        }
        self.0.extend(rows.iter().map(|row| (row.clone(), since)));
    }

    /// `shown` with the conversations `ids` where they were: they stay after
    /// all.
    pub fn put_back(&self, shown: &[Value], ids: &[String]) -> Vec<Value> {
        let mut rows = shown.to_vec();
        for (at, (row, _)) in self.0.iter().enumerate() {
            let place = |of: &Value| rows.iter().position(|one| row_key(one) == row_key(of));
            if !ids.contains(&str_of(row, "thread_id")) || place(row).is_some() {
                continue;
            }
            let before = self.0[..at].iter().rev().find_map(|(one, _)| place(one));
            rows.insert(before.map_or(0, |before| before + 1), row.clone());
        }
        rows
    }
}

/// What tells a row from others: posts of one feed share its thread.
fn row_key(row: &Value) -> String {
    format!("{}\n{}", str_of(row, "thread_id"), str_of(row, "id"))
}

/// What a listed folder goes by: its name, or `inbox`, which feeds call theirs
/// something else than its id.
pub fn folder_id(folder: &Value) -> String {
    match str_of(folder, "name") {
        name if folder["role"] == "inbox" && !same_folder(&name, "inbox") => "inbox".to_string(),
        name => name,
    }
}

/// Whether `row` is read with the folder `spec`, `but` for some accounts.
fn reads(spec: &ColumnSpec, but: &[String], row: &Value, accounts: &[Value]) -> bool {
    spec.covers(row, accounts) && !but.contains(&str_of(row, "account_id"))
}

/// Those that what was asked for at `since` may not have yet.
fn after(all: &[Entry], since: u64) -> impl Iterator<Item = &What> {
    all.iter()
        .filter(move |entry| entry.ended.is_none_or(|ended| ended > since))
        .map(|entry| &entry.what)
}

fn unread_of(thread: &Value) -> u64 {
    thread["unread_count"].as_u64().unwrap_or(0)
}

/// The folder whose feeds the card of them all stands for.
fn scope(all: &Value) -> ColumnSpec {
    ColumnSpec::new(&str_of(all, "account_id"), &str_of(all, "folder_id"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accounts() -> Vec<Value> {
        vec![
            json!({ "id": "a" }),
            json!({ "id": "news", "provider": "rss" }),
        ]
    }

    fn feeds() -> Vec<Value> {
        let row = |id: &str, folder: &str, unread: u64, all: bool| {
            json!({ "thread_id": id, "account_id": "news", "folder_id": folder,
                "unread_count": unread, "all_feeds": all })
        };
        vec![
            row("all", "inbox", 5, true),
            row("one", "inbox", 3, false),
            row("two", "Tech", 2, false),
            row("read", "inbox", 0, false),
        ]
    }

    fn mail(id: &str, folder: &str, unread: u64) -> Value {
        json!({ "thread_id": id, "account_id": "a", "folder_id": folder,
            "starred": false, "unread_count": unread })
    }

    fn counts(marks: &Marks, mut rows: Vec<Value>, since: u64) -> Vec<u64> {
        // Laid over once more, it changes nothing more.
        marks.show(&mut rows, since, &accounts());
        marks.show(&mut rows, since, &accounts());
        rows.iter().map(unread_of).collect()
    }

    #[test]
    fn a_feed_marked_counts_on_the_card_of_them_all() {
        let looks = |at: usize, seen: bool| {
            let marks = Marks::default();
            marks.begin_thread(&feeds()[at], Mark::Read(seen));
            counts(&marks, feeds(), 0)
        };
        assert_eq!(looks(1, true), [2, 0, 2, 0]);
        assert_eq!(looks(3, false), [6, 3, 2, 1]);
        assert_eq!(looks(0, true), [0, 0, 0, 0]);
        assert_eq!(looks(0, false), [5, 3, 2, 0]);

        // Read as one, so are those a later page brings, without its card.
        let marks = Marks::default();
        marks.begin_thread(&feeds()[0], Mark::Read(true));
        assert_eq!(counts(&marks, feeds()[1..].to_vec(), 0), [0, 0, 0]);
    }

    #[test]
    fn the_latest_mark_holds() {
        let row = mail("x", "INBOX", 2);
        let marks = Marks::default();
        marks.begin_thread(&row, Mark::Read(false));
        marks.begin_folder(&ColumnSpec::new("a", "inbox"));
        assert_eq!(counts(&marks, vec![row.clone()], 0), [0]);
        marks.begin_thread(&mail("x", "INBOX", 0), Mark::Read(false));
        assert_eq!(counts(&marks, vec![row.clone()], 0), [1]);

        marks.begin_thread(&row, Mark::Star(true));
        marks.begin_thread(&row, Mark::Mute(true));
        let feed = json!({ "thread_id": "f", "feed_url": "x", "has_starred_items": true });
        marks.begin_thread(&feed, Mark::Star(false));
        let mut rows = [row, feed];
        marks.show(&mut rows, 0, &accounts());
        assert_eq!(
            (&rows[0]["starred"], &rows[0]["muted"]),
            (&json!(true), &json!(true))
        );
        assert_eq!(rows[1]["has_starred_items"], false);
    }

    #[test]
    fn a_mark_shows_on_what_was_asked_for_before_it_ended() {
        let row = mail("x", "INBOX", 2);
        let marks = Marks::default();
        let before = marks.now();
        let ticket = marks.begin_thread(&row, Mark::Read(true));
        let during = marks.now();
        marks.end(ticket, true);
        assert_eq!(counts(&marks, vec![row.clone()], before), [0]);
        assert_eq!(counts(&marks, vec![row.clone()], during), [0]);
        // From here on, the store knows better.
        assert_eq!(counts(&marks, vec![row.clone()], marks.now()), [2]);

        // Refused, it never was.
        let ticket = marks.begin_thread(&row, Mark::Star(true));
        marks.end(ticket, false);
        let mut rows = [row];
        marks.show(&mut rows, during, &accounts());
        assert_eq!(rows[0]["starred"], false);
    }

    #[test]
    fn what_was_refused_looks_as_it_did() {
        let (x, y) = (mail("x", "INBOX", 2), mail("y", "INBOX", 1));
        let marks = Marks::default();
        let mut stored = Stored::default();
        stored.keep(std::slice::from_ref(&x), marks.now(), false);
        let again = |shown: &[Value], stored: &Stored| -> Vec<u64> {
            let rows = marks.shown_again(shown, stored, &accounts());
            rows.iter().map(unread_of).collect()
        };
        let folder = marks.begin_folder(&ColumnSpec::new("a", "INBOX"));
        stored.keep(std::slice::from_ref(&y), marks.now(), true);
        let one = marks.begin_thread(&x, Mark::Read(true));
        let shown = [mail("x", "INBOX", 0), mail("y", "INBOX", 0)];
        assert_eq!(again(&shown, &stored), [0, 0]);
        marks.end(folder, false);
        assert_eq!(again(&shown, &stored), [0, 1]);
        marks.end(one, true);
        assert_eq!(again(&shown, &stored), [0, 1]);
        // Of every account's, one refused.
        let all = marks.begin_folder(&ColumnSpec::everywhere("inbox"));
        assert!(!marks.is_settled());
        assert_eq!(again(&shown, &stored), [0, 0]);
        marks.end_but(all, vec!["a".to_string()]);
        assert!(marks.is_settled());
        assert_eq!(again(&shown, &stored), [0, 1]);
        // One that isn't of the store stays as it is.
        assert_eq!(again(&[mail("z", "INBOX", 4)], &stored), [4]);
    }

    #[test]
    fn a_folder_counts_what_is_marked_in_it() {
        let inbox = json!({ "account_id": "a", "folder_id": "INBOX", "folder_role": "inbox" });
        let work = json!({ "account_id": "a", "folder_id": "Work", "folder_role": "folder" });
        let marks = Marks::default();
        marks.begin_thread(&mail("x", "INBOX", 2), Mark::Read(true));
        marks.begin_thread(&mail("y", "INBOX", 0), Mark::Read(false));
        let count = |folder: &Value| marks.count(folder, 7, 0, &accounts());
        assert_eq!((count(&inbox), count(&work)), (6, 7));
        marks.begin_folder(&ColumnSpec::everywhere("inbox"));
        assert_eq!((count(&inbox), count(&work)), (0, 7));

        // Feeds call their inbox by another name than its id.
        let marks = Marks::default();
        marks.begin_folder(&ColumnSpec::new("news", "inbox"));
        let mut listed = [
            json!({ "name": "All feeds", "role": "inbox", "unread": 5 }),
            json!({ "name": "Tech", "role": "folder", "unread": 2 }),
        ];
        assert_eq!(folder_id(&listed[0]), "inbox");
        marks.count_folders("news", &mut listed, 0, &accounts());
        assert_eq!(
            (&listed[0]["unread"], &listed[1]["unread"]),
            (&json!(0), &json!(0))
        );
    }

    fn ids(rows: &[Value]) -> Vec<String> {
        rows.iter().map(|row| str_of(row, "thread_id")).collect()
    }

    #[test]
    fn what_leaves_is_gone_before_the_server_agrees() {
        let rows = ["x", "y", "z"].map(|id| mail(id, "INBOX", 1));
        let inbox = json!({ "account_id": "a", "folder_id": "INBOX", "folder_role": "inbox" });
        let marks = Marks::default();
        let mut stored = Stored::default();
        stored.keep(&rows, marks.now(), false);
        let read_at = |since: u64| {
            let mut read = rows.to_vec();
            marks.drop_gone(&mut read, since);
            ids(&read)
        };
        let before = marks.now();
        let ticket = marks.begin_leaving(&rows[1]);
        let during = marks.now();
        assert!(marks.is_leaving("y") && !marks.is_leaving("x"));
        let shown = marks.shown_again(&rows, &stored, &accounts());
        assert_eq!(ids(&shown), ["x", "z"]);
        assert_eq!(read_at(during), ["x", "z"]);
        assert_eq!(marks.count(&inbox, 3, before, &accounts()), 2);

        // Read before it was gone, a list may have it still.
        marks.end(ticket, true);
        assert!(!marks.any_leaving());
        assert_eq!(read_at(during), ["x", "z"]);
        // Read after, it is there because it was put back.
        assert_eq!(read_at(marks.now()), ["x", "y", "z"]);
    }

    #[test]
    fn what_was_refused_to_leave_goes_back_to_its_place() {
        let rows = ["x", "y", "z"].map(|id| mail(id, "INBOX", 1));
        let marks = Marks::default();
        let mut stored = Stored::default();
        stored.keep(&rows, marks.now(), false);
        let back = |shown: &[Value], id: &str| ids(&stored.put_back(shown, &[id.to_string()]));
        let ticket = marks.begin_leaving(&rows[1]);
        marks.end(ticket, false);
        assert!(!marks.any_leaving());
        assert_eq!(
            back(&[rows[0].clone(), rows[2].clone()], "y"),
            ["x", "y", "z"]
        );
        assert_eq!(back(&rows[1..], "x"), ["x", "y", "z"]);
        // The one before it is gone too, or it is not of this list.
        assert_eq!(back(&rows[..1], "z"), ["x", "z"]);
        assert_eq!(back(&rows, "y"), ["x", "y", "z"]);
        assert_eq!(back(&rows, "other"), ["x", "y", "z"]);
    }

    #[test]
    fn a_message_leaves_while_its_conversation_stays() {
        let one = |id: &str| json!({ "id": id, "thread_id": "x", "account_id": "a" });
        let marks = Marks::default();
        let ticket = marks.begin_removing(&one("1"));
        let left = |since: u64| {
            let mut read = vec![one("1"), one("2")];
            marks.drop_removed(&mut read, since);
            read.len()
        };
        let during = marks.now();
        assert!(marks.is_removing("1") && marks.any_leaving() && !marks.is_leaving("x"));
        assert_eq!(left(during), 1);
        // The whole of it, or other mail of the account, goes after it.
        let whole = marks.begin_leaving(&mail("x", "INBOX", 1));
        assert!(marks.waits(whole, &accounts()));
        marks.end(ticket, true);
        assert!(!marks.waits(whole, &accounts()) && !marks.is_removing("1"));
        assert_eq!((left(during), left(marks.now())), (1, 2));

        // Refused, it is given back once.
        let ticket = marks.begin_removing(&one("2"));
        let mut held = vec![one("1"), one("2")];
        assert!(marks.take_refused(&mut held).is_empty());
        marks.end(ticket, false);
        assert_eq!(marks.take_refused(&mut held), [one("2")]);
        assert_eq!(held, [one("1")]);
    }

    #[test]
    fn those_leaving_one_account_take_turns() {
        let marks = Marks::default();
        let (x, y) = (mail("x", "INBOX", 1), mail("y", "INBOX", 1));
        let mut other = mail("z", "INBOX", 1);
        other["account_id"] = json!("b");
        let read = marks.begin_thread(&x, Mark::Read(true));
        let tickets = [&x, &y, &other].map(|row| marks.begin_leaving(row));
        let waits = |ticket: u64| marks.waits(ticket, &accounts());
        // Marked first, it has to be there still.
        assert_eq!(tickets.map(waits), [true, true, false]);
        marks.end(read, true);
        assert_eq!(tickets.map(waits), [false, true, false]);
        marks.end(tickets[0], true);
        assert_eq!(tickets.map(waits), [false, false, false]);
    }

    #[test]
    fn one_that_undoes_another_waits_for_it() {
        let (x, y) = (mail("x", "INBOX", 2), mail("y", "INBOX", 2));
        let marks = Marks::default();
        let star = marks.begin_thread(&x, Mark::Star(true));
        let unstar = marks.begin_thread(&x, Mark::Star(false));
        let read = marks.begin_thread(&x, Mark::Read(true));
        let other = marks.begin_thread(&y, Mark::Star(false));
        let folder = marks.begin_folder(&ColumnSpec::new("a", "inbox"));
        let waits = |ticket| marks.waits(ticket, &accounts());
        assert_eq!(
            [star, unstar, read, other, folder].map(waits),
            [false, true, false, false, true]
        );
        // The same one in another folder, but not a message of its own.
        let ids = ["a#INBOX#t.k", "a#Archive#t.k", "a#INBOX#7", "a#Archive#7"];
        let rows = ids.map(|id| mail(id, "INBOX", 1));
        assert!(same_conversation(&rows[0], &rows[1]));
        assert!(!same_conversation(&rows[2], &rows[3]));
        assert!(!same_conversation(&rows[0], &rows[2]));
        marks.end(star, true);
        marks.end(read, false);
        assert!(!waits(unstar) && !waits(folder));
    }
}
