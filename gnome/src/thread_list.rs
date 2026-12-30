//! The mail list in the middle pane: its title, filter and search, loading its
//! conversations, and the rows it shows them in.

use super::folder_switcher::{FOLDERS, Shown, unified_title};
use super::i18n::{because, t, tf};
use super::reader_tabs::Target;
use super::{
    Mailbox, Window, attachments, board, boards, chat_list, chat_sources, folders, i18n, is_feeds,
    label, mail_actions, menus, more, people, short_date, str_of, with_param,
};
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Load {
    /// Show what is stored, with a spinner meanwhile.
    Show,
    /// Ask the core to fetch from the servers first; the list stays up.
    Fetch,
    /// Redraw from what is stored, without a spinner.
    Quiet,
    /// Read on at the end of the list.
    More,
}

/// What a row or card shows, whatever it is of (see `card_row`).
pub struct Card {
    pub avatar: adw::Avatar,
    /// The name, and what stands beside it.
    pub who: gtk::Box,
    /// In seconds; 0 for none.
    pub date: i64,
    pub unread: bool,
    /// What is below the name.
    pub lines: Vec<gtk::Widget>,
    /// The title in full, as the row may cut it short.
    pub tooltip: String,
}

impl Window {
    /// Open what is picked in the mail list, and read it on at its end.
    pub(super) fn wire_thread_list(self: &Rc<Self>) {
        let w = self.clone();
        self.thread_list.connect_row_activated(move |_, row| {
            let thread = w.threads.borrow().get(row.index() as usize).cloned();
            if let Some(thread) = thread {
                w.clone().open_thread(thread, Target::Current);
            }
        });
        self.wire_picks();
        self.wire_triage(&self.thread_list);
        let w = Rc::downgrade(self);
        self.pager.connect(move || {
            if let Some(w) = w.upgrade() {
                w.load_threads(Load::More);
            }
        });
        let w = self.clone();
        on_double_click(&self.thread_list, move |index| {
            let thread = w.threads.borrow().get(index).cloned();
            if let Some(thread) = thread {
                w.keep_thread(&str_of(&thread, "thread_id"));
            }
        });
    }

    /// The mail search's options, plus Meron's "Search in": the folder shown
    /// or every folder.
    pub(super) fn wire_mail_search(self: &Rc<Self>) {
        self.wire_search_options(&self.mail_search);
        self.wire_saving_searches();
        let label = gtk::Label::builder()
            .label(t("search.searchIn"))
            .hexpand(true)
            .xalign(0.0)
            .build();
        let folder = gtk::ToggleButton::with_label(t("search.scope.folder"));
        let all = self.search_everywhere.clone();
        all.set_group(Some(&folder));
        folder.set_active(true);
        let choice = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        choice.add_css_class("linked");
        choice.append(&folder);
        choice.append(&all);
        self.mail_search.options.scope.append(&label);
        self.mail_search.options.scope.append(&choice);
        let w = self.clone();
        all.connect_toggled(move |all| {
            w.search_all.set(all.is_active());
            if !w.search.text().is_empty() {
                w.clone().load_threads(Load::Show);
            }
        });
    }

    /// Name the mailbox shown above its list. The folder it shows, and its
    /// account if it is of one.
    pub(super) fn show_title(&self) -> (Shown, Option<String>) {
        let mailbox = self.mailbox.borrow().clone();
        let feeds = matches!(&mailbox, Mailbox::Account { feeds: true, .. });
        self.add_feed.set_visible(feeds);
        // A folder picked for mail (Sent, say) stays chosen for when the user
        // comes back to it: feeds have their inbox, and folders of their own.
        let shown = match self.folder.borrow().clone() {
            Shown::Role(_) if feeds => Shown::Role(&FOLDERS[0]),
            // A smart folder is a list of its own.
            _ if matches!(&mailbox, Mailbox::View { .. }) => Shown::Role(&FOLDERS[0]),
            // Local folders' own store has no such list.
            Shown::Starred if matches!(&mailbox, Mailbox::Account { id, .. } if id == "local") => {
                Shown::Role(&FOLDERS[0])
            }
            shown => shown,
        };
        let (title, account) = match &mailbox {
            Mailbox::View { name, .. } => (name.clone(), None),
            Mailbox::Unified if shown == Shown::Starred => (shown.label().to_string(), None),
            Mailbox::Unified => (
                match &shown {
                    Shown::Role(role) => unified_title(role).to_string(),
                    shown => shown.label().to_string(),
                },
                None,
            ),
            Mailbox::Account {
                id,
                name,
                feeds: true,
            } if shown.is_inbox() => (name.clone(), Some(id.clone())),
            Mailbox::Account { id, name, .. } => {
                (format!("{name} · {}", shown.label()), Some(id.clone()))
            }
        };
        self.mailbox_title.set_label(&title);
        self.show_trouble();
        (shown, account)
    }

    /// The list's filter, from the menu beside its title.
    pub(super) fn wire_list_filter(self: &Rc<Self>) {
        let which = gio::SimpleAction::new_stateful(
            "list-filter",
            Some(glib::VariantTy::STRING),
            &"".to_variant(),
        );
        let w = Rc::downgrade(self);
        which.connect_activate(move |action, chosen| {
            let (Some(w), Some(chosen)) = (w.upgrade(), chosen) else {
                return;
            };
            action.set_state(chosen);
            w.list_filter
                .set(board::Filter::named(chosen.str().unwrap_or_default()));
            w.filter_changed();
        });
        self.window.add_action(&which);
        let files = gio::SimpleAction::new_stateful("list-attachments", None, &false.to_variant());
        let w = Rc::downgrade(self);
        files.connect_activate(move |action, _| {
            let Some(w) = w.upgrade() else { return };
            let on = !w.list_attachments.get();
            action.set_state(&on.to_variant());
            w.list_attachments.set(on);
            w.filter_changed();
        });
        self.window.add_action(&files);
        let w = Rc::downgrade(self);
        menus::made_as_it_opens(&self.filter_button, move |window| {
            let which = [
                ("meron-inbox-symbolic", t("filters.all"), ""),
                ("mail-unread-symbolic", t("filters.unread"), "unread"),
                ("starred-symbolic", t("filters.starred"), "starred"),
            ];
            // People have unread mail or not; the rest is of messages.
            let people = w.upgrade().is_some_and(|w| w.people_shown().is_some());
            let which = which
                .into_iter()
                .filter(|(_, _, name)| !people || *name != "starred");
            let which = which.map(|(icon, text, name)| {
                let name = Some(name.to_variant());
                menus::Item::act(window, icon, text, "win.list-filter", name)
            });
            let files = menus::Item::act(
                window,
                "mail-attachment-symbolic",
                t("filters.hasAttachment"),
                "win.list-attachments",
                None,
            );
            let mut groups = vec![which.collect()];
            if !people {
                groups.push(vec![files]);
            }
            groups
        });
    }

    fn filter_changed(self: &Rc<Self>) {
        self.clone().load_threads(Load::Show);
        self.clone().load_threads(Load::Fetch);
    }

    /// An older page came to nothing: what was listed before shows again.
    fn stop_looking_further(&self) {
        // A folder never fetched still waits on its first sync.
        if self.awaiting_sync.borrow().is_some() {
            return;
        }
        let empty = self.threads.borrow().is_empty();
        self.thread_stack
            .set_visible_child_name(if empty { "empty" } else { "list" });
    }

    /// Fill the middle pane.
    pub(super) fn load_threads(self: Rc<Self>, load: Load) {
        let mailbox = self.mailbox.borrow().clone();
        let (shown, account) = self.show_title();
        self.follow_list_kind();
        if let Some(view) = self.people_shown() {
            return self.load_people(view, load);
        }
        let query = self.search.text().to_string();
        let all_folders = self.search_all.get();
        let filter = self.list_filter.get();
        let with_files = self.list_attachments.get();
        if load == Load::Show {
            self.thread_stack.set_visible_child_name("loading");
            self.pager.restart();
            // What is stored shows meanwhile.
            if !query.trim().is_empty()
                && shown != Shown::Starred
                && self.searches_server(account.as_deref().unwrap_or_default())
            {
                let w = Rc::downgrade(&self);
                self.pager.search(move || {
                    if let Some(w) = w.upgrade() {
                        w.load_threads(Load::Fetch);
                    }
                });
            }
        }
        let more = match load {
            Load::More => match self.pager.begin() {
                Some(more) => {
                    if self.threads.borrow().is_empty() {
                        self.thread_stack.set_visible_child_name("loading");
                    }
                    Some(more)
                }
                None => return,
            },
            _ => None,
        };
        // Redrawn, the list goes as far as it did.
        let limit = if more.is_some() {
            more::PAGE
        } else {
            self.pager.limit()
        };
        let seq = self.loads_started.get() + 1;
        self.loads_started.set(seq);
        if load == Load::Fetch {
            self.fetch_started.set(seq);
            self.pager.asked();
        }
        // A new view waits on no sync until its folder says it needs one; an
        // error for the old one mustn't land in it.
        if load == Load::Show {
            self.awaiting_sync.replace(None);
        }
        let badges = self.badge_seq();
        let since = self.board.marks.now();
        glib::spawn_future_local(async move {
            let from_there = |mut params: Value| {
                if let Some(more) = &more {
                    params["before_cursor"] = json!(more.cursor);
                }
                params
            };
            let params = from_there(json!({
                "limit": limit,
                "refresh": load == Load::Fetch,
                "query": query,
                "scope": if all_folders { "all" } else { "folder" },
                "filter": filter.name(),
                "attachments": with_files,
            }));
            // An account's folder is read from the account itself, the unified
            // view from every account's at once.
            let result = match account.as_ref() {
                _ if shown == Shown::Starred => {
                    let asked = from_there(json!({
                        "limit": limit,
                        "query": query,
                        "filter": filter.name(),
                        "attachments": with_files,
                    }));
                    self.starred(asked, account.as_deref()).await
                }
                Some(id) => self.clone().load_account(id, &shown, load, params).await,
                None => {
                    let role = match &shown {
                        Shown::Role(folder) => folder.role,
                        _ => FOLDERS[0].role,
                    };
                    let mut params = with_param(params, "folder_role", json!(role));
                    if let Mailbox::View { id, .. } = &mailbox {
                        params["account"] = json!(format!("view:{id}"));
                    }
                    let result = self.core.call("messages.unifiedRecent", params).await;
                    // The strip's badges count unread mail in the inboxes.
                    // They hold even if the user has moved on meanwhile: a
                    // redraw as mail comes in leaves them to this load, and
                    // nothing else would count again.
                    // A later page counts only the accounts it is from.
                    if let Ok(result) = &result
                        && more.is_none()
                        && query.is_empty()
                        && shown.is_inbox()
                        && mailbox == Mailbox::Unified
                    {
                        self.show_badges(badges, since, &result["folder_unreads"]);
                    }
                    result
                }
            };
            // The user may have moved on meanwhile.
            if *self.mailbox.borrow() != mailbox
                || self.search.text() != query
                || self.search_all.get() != all_folders
                || self.list_filter.get() != filter
                || self.list_attachments.get() != with_files
                || self.show_title().0 != shown
                // The smart folder shown may have come to list people.
                || self.people_shown().is_some()
            {
                // Nothing if it is another list by now.
                if let Some(more) = &more {
                    self.pager.end(more);
                }
                return;
            }
            let paused = account.as_ref().is_some_and(|id| {
                self.accounts
                    .borrow()
                    .iter()
                    .any(|account| str_of(account, "id") == *id && account["paused"] == true)
            });
            if let Some(more) = &more
                && !self.pager.follows(more)
            {
                if self.pager.is_of(more) {
                    self.stop_looking_further();
                }
                return;
            }
            // Shown with no fetch after it (as a search is cleared), a folder
            // never fetched would wait on a sync nobody started. Only a Show
            // starts one, so redraws while a sync runs don't start more; and
            // before the check below, so a redraw shown first can't skip it.
            let never_synced = result
                .as_ref()
                .is_ok_and(|page| page["folder_synced"].as_bool() == Some(false));
            if load == Load::Show
                && never_synced
                && query.is_empty()
                && !paused
                && self.fetch_started.get() < seq
            {
                self.clone().load_threads(Load::Fetch);
            }
            // A later load already shown has newer mail, except that a
            // search on the servers finds mail the store doesn't have: that
            // shows over a redraw from the store. Otherwise a fetch brings
            // mail the later load may have read the store too early for.
            let live_search = load == Load::Fetch && !query.is_empty();
            // Asked again since, the servers' later answer is the one to show.
            if live_search && seq < self.fetch_started.get() {
                return;
            }
            if live_search {
                self.pager.searched();
            }
            if live_search
                && more.is_none()
                && let Err(err) = &result
            {
                // What this computer has of it shows, which may still be on
                // its way.
                self.say(&because(t("mobile.status.loadFailed"), err));
                self.load_threads(Load::Quiet);
                return;
            }
            if live_search && result.as_ref().is_ok_and(more::is_partial_search) {
                self.say(t("threads.searchServerUnavailable"));
            }
            if seq < self.load_shown.get() && !live_search {
                if let Some(more) = &more {
                    self.pager.end(more);
                    self.stop_looking_further();
                }
                if load == Load::Fetch {
                    self.load_threads(Load::Quiet);
                }
                return;
            }
            self.load_shown.set(seq.max(self.load_shown.get()));
            let result = match result {
                Ok(result) => result,
                Err(err) if more.is_some() => {
                    // What was read stays.
                    self.stop_looking_further();
                    self.say(&because(t("mobile.status.loadOlderMessagesFailed"), &err));
                    if let Some(more) = &more {
                        self.pager.failed(more);
                    }
                    return;
                }

                Err(err) => {
                    self.thread_empty.set_title(t("mobile.status.loadFailed"));
                    self.thread_empty.set_description(Some(&i18n::plain(&err)));
                    self.thread_empty.set_child(None::<&gtk::Widget>);
                    self.thread_stack.set_visible_child_name("empty");
                    return;
                }
            };
            let mut threads: Vec<Value> = result["threads"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|thread| {
                    account
                        .as_deref()
                        .is_none_or(|id| str_of(thread, "account_id") == id)
                })
                // Not every list the core gives is filtered there.
                .filter(|thread| {
                    filter.passes(thread) && (!with_files || thread["has_attachments"] == true)
                })
                .collect();
            let mut stored = self.stored.borrow_mut();
            stored.keep(&threads, since, more.is_some());
            drop(stored);
            self.show_marked(&mut threads, since);
            // One marked while this was read may not pass any more.
            if self.board.marks.is_settled() {
                threads.retain(|thread| filter.passes(thread));
            }
            let next = str_of(&result, "next_cursor");
            let threads = match &more {
                Some(more) => {
                    let listed = self.listed.borrow().clone();
                    let before = listed.len();
                    let threads = more::joined(listed, threads);
                    let count = threads.len() - before;
                    let partly = more::is_partial(&result);
                    self.pager.grew(more, next, count, partly);
                    threads
                }
                None => {
                    self.pager.reread(next);
                    threads
                }
            };
            self.listed.replace(threads.clone());
            let threads = match &mailbox {
                Mailbox::View { id, .. } if !with_files => {
                    let chats = self.chats_of(&self.view_chats(id));
                    chat_sources::mixed(threads, self.chats_passing(chats, filter, &query))
                }
                _ => threads,
            };
            let shown_threads = self.threads.borrow().clone();
            let filtered = filter != board::Filter::All || with_files;
            let threads = match self.open_thread_id.borrow().as_deref() {
                // The conversation being read stays, though it isn't unread
                // any more, as in Meron.
                Some(open) if filtered && load != Load::Show => {
                    keeping(&shown_threads, threads, open, filter)
                }
                _ => threads,
            };
            self.clone()
                .fill_list(&self.thread_list, &shown_threads, &threads);
            let missing = result["missing"].as_bool().unwrap_or(false);
            // A folder never fetched isn't empty yet: the spinner stays until
            // its first sync is in, or fails (see sync_failed). A paused
            // account doesn't sync, so it says so instead.
            // Of several accounts, the core names those folders.
            let unsynced_there = result["unsynced_folders"].as_array().and_then(|folders| {
                folders.iter().find(|folder| {
                    self.account(&str_of(folder, "account_id"))
                        .is_some_and(|account| account["paused"] != true)
                })
            });
            let unlisted = account.is_none()
                && matches!(&shown, Shown::Role(_))
                && !shown.is_inbox()
                && self.awaits_folders();
            let unsynced = query.is_empty()
                && (result["folder_synced"].as_bool() == Some(false)
                    || unsynced_there.is_some()
                    || unlisted);
            let waiting = unsynced
                && !paused
                && threads.is_empty()
                && (load != Load::Quiet
                    || self.thread_stack.visible_child_name().as_deref() == Some("loading"));
            let awaited = waiting
                .then(|| {
                    let there =
                        |folder| (str_of(folder, "account_id"), str_of(folder, "folder_id"));
                    account
                        .clone()
                        .zip(result["folder_name"].as_str().map(str::to_string))
                        .or(unsynced_there.map(there))
                })
                .flatten();
            self.awaiting_sync.replace(awaited);
            let account_name = match &mailbox {
                Mailbox::Account { name, .. } => name.clone(),
                _ => String::new(),
            };
            let is_view = matches!(&mailbox, Mailbox::View { .. });
            let description = tf(
                "folders.missingRole",
                &[("accountName", &account_name), ("label", &shown.label())],
            );
            let feeds = matches!(&mailbox, Mailbox::Account { feeds: true, .. });
            let (title, description) = if missing {
                (
                    t("sync.status.folderNotFound").to_string(),
                    Some(description.as_str()),
                )
            } else if unsynced && paused {
                (
                    t("empty.nothingHereYet").to_string(),
                    Some(t("chats.paused")),
                )
            } else if !query.is_empty() {
                (
                    t("empty.noMatchingMail").to_string(),
                    Some(t("empty.adjustSearchFilter")),
                )
            } else if filtered {
                (
                    match (filter, with_files) {
                        (board::Filter::Unread, false) => t("mobile.status.noUnreadMessages"),
                        (board::Filter::Starred, false) => t("empty.noStarredItems"),
                        (board::Filter::All, _) => t("empty.noMatchingMail"),
                        _ => t("empty.nothingHereYet"),
                    }
                    .to_string(),
                    Some(t("empty.adjustSearchFilter")),
                )
            } else if shown == Shown::Starred {
                (
                    t("empty.noStarredItems").to_string(),
                    Some(t("empty.noStarredItemsText")),
                )
            } else if feeds && shown.is_inbox() {
                (
                    t("empty.noFeeds").to_string(),
                    Some(t("empty.addFeedToStart")),
                )
            } else if is_view {
                (t("empty.nothingHereYet").to_string(), None)
            } else if shown.is_inbox() {
                (t("empty.inboxEmpty").to_string(), None)
            } else if feeds {
                (t("empty.noFeeds").to_string(), Some(t("feeds.folderHint")))
            } else {
                (t("empty.nothingHereYet").to_string(), None)
            };
            self.thread_empty.set_icon_name(Some(if query.is_empty() {
                shown.icon()
            } else {
                "edit-find-symbolic"
            }));
            self.thread_empty.set_title(&title);
            self.thread_empty.set_description(description);
            self.thread_empty.set_child(None::<&gtk::Widget>);
            // What the filter lets through may be further down.
            if self.pager.has_more() {
                let further = gtk::Button::builder()
                    .label(t("threads.actions.loadMore"))
                    .halign(gtk::Align::Center)
                    .css_classes(["pill"])
                    .build();
                let w = Rc::downgrade(&self);
                further.connect_clicked(move |_| {
                    if let Some(w) = w.upgrade() {
                        w.load_threads(Load::More);
                    }
                });
                self.thread_empty.set_child(Some(&further));
            }
            // Without accounts, the first thing to do is add one.
            if self.accounts.borrow().is_empty() && query.is_empty() {
                self.thread_empty
                    .set_icon_name(Some("mail-unread-symbolic"));
                self.thread_empty.set_title(t("empty.welcomeTitle"));
                self.thread_empty
                    .set_description(Some(t("empty.mailSetupText")));
                let add = gtk::Button::builder()
                    .label(t("accounts.actions.addAccount"))
                    .action_name("win.add-account")
                    .halign(gtk::Align::Center)
                    .css_classes(["pill", "suggested-action"])
                    .build();
                let choices = gtk::Box::new(gtk::Orientation::Vertical, 12);
                choices.append(&add);
                if self.server().is_none() {
                    let server = gtk::Button::builder()
                        .label(t("profiles.addServer"))
                        .action_name("win.servers")
                        .halign(gtk::Align::Center)
                        .css_classes(["pill"])
                        .build();
                    choices.append(&server);
                }
                self.thread_empty.set_child(Some(&choices));
            }
            self.thread_stack
                .set_visible_child_name(if !threads.is_empty() {
                    "list"
                } else if waiting || self.pager.is_searching() {
                    "loading"
                } else {
                    "empty"
                });
            *self.threads.borrow_mut() = threads;
        });
    }

    /// Whether the mail of `account`, or of several, is searched on a server.
    pub(super) fn searches_server(&self, account: &str) -> bool {
        self.account(account)
            .is_none_or(|known| account != "local" && !is_feeds(&known) && known["paused"] != true)
    }

    /// One page of a mail account's folder. The account's folders are read
    /// first, for the switcher and to find the folder holding a role; a role
    /// the account has no folder for gives no threads and `missing`.
    async fn load_account(
        self: Rc<Self>,
        account: &str,
        shown: &Shown,
        load: Load,
        params: Value,
    ) -> Result<Value, String> {
        let since = self.board.marks.now();
        // A search needs no new list of them, and does without a connection.
        let refresh = load == Load::Fetch && str_of(&params, "query").is_empty();
        let listed = self
            .core
            .call(
                "folders.list",
                json!({ "account": account, "refresh": refresh }),
            )
            .await?;
        let listed = listed["folders"].as_array().cloned().unwrap_or_default();
        let name = match shown {
            Shown::Own { name, .. } => Some(name.clone()),
            Shown::Role(folder) => folders::for_role(&listed, folder.role),
            Shown::Starred => None,
        };
        self.show_account_folders(account, listed, since);
        let Some(name) = name else {
            return Ok(json!({ "threads": [], "missing": true }));
        };
        let params = with_param(params, "account", json!(account));
        let params = with_param(params, "folder", json!(name));
        let params = with_param(params, "group", json!(true));
        let page = self.core.call("messages.recent", params).await?;
        Ok(with_param(page, "folder_name", json!(name)))
    }

    /// The core couldn't fetch a folder: if the list waits on its first
    /// sync, it says so rather than spin on.
    pub(super) fn sync_failed(&self, detail: &Value) {
        let failed = Some((str_of(detail, "account"), str_of(detail, "folder")));
        if *self.awaiting_sync.borrow() == failed
            && self.thread_stack.visible_child_name().as_deref() == Some("loading")
        {
            self.awaiting_sync.replace(None);
            self.thread_empty
                .set_icon_name(Some("network-error-symbolic"));
            self.thread_empty.set_title(t("mobile.status.loadFailed"));
            self.thread_empty
                .set_description(Some(&i18n::plain(&str_of(detail, "message"))));
            self.thread_empty.set_child(None::<&gtk::Widget>);
            self.thread_stack.set_visible_child_name("empty");
        }
    }

    /// A thread: avatar, sender and date, then subject and preview. The same in
    /// the mailbox's list and on the board, as in Meron; `mixed` where threads
    /// of several accounts are listed.
    pub(super) fn thread_row(self: Rc<Self>, thread: &Value, mixed: bool) -> gtk::ListBoxRow {
        if chat_sources::is_chat(thread) {
            let card = self.chat_card(thread, false, 40);
            return self.card_row(thread, card, mixed);
        }
        if people::is_person(thread) {
            let card = self.person_card(thread);
            let says = self.person_says(thread);
            let row = self.card_row(thread, card, mixed);
            row.update_property(&[gtk::accessible::Property::Label(&says)]);
            return row;
        }
        let sender = thread_name(thread);
        let unread = thread["unread_count"].as_u64().unwrap_or(0);
        // Mail marks a starred thread with "starred"; a feed with
        // "has_starred_items" (any of its posts).
        let starred = thread["starred"].as_bool().unwrap_or(false)
            || thread["has_starred_items"].as_bool().unwrap_or(false);
        let bold: &[&str] = if unread > 0 { &["unread"] } else { &["read"] };

        let avatar = crate::avatar::new(40, Some(&sender), true);
        if is_feed_thread(thread) {
            self.feed_picture(&avatar, thread);
        } else {
            self.picture(&avatar, &str_of(thread, "from_addr"));
        }

        let name = label(&boards::one_line(&sender), bold);
        name.add_css_class("row-name");
        let who = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        who.append(&name);
        // How many messages the conversation has, once answered.
        let messages = thread["message_count"].as_u64().unwrap_or(0);
        if messages > 1 {
            who.append(&label(&messages.to_string(), &["caption", "dim-label"]));
        }
        let subject_line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if starred {
            let star = gtk::Image::from_icon_name("starred-symbolic");
            star.add_css_class("star");
            subject_line.append(&star);
        }
        if thread["muted"] == true {
            subject_line.append(&chat_list::small_icon(
                "notifications-disabled-symbolic",
                t("settings.account.muted"),
            ));
        }
        // The second line is the subject, as in Meron. A feed thread's subject
        // is the feed's name, so it shows its latest post's title instead.
        let is_feed = is_feed_thread(thread);
        let whole = str_of(thread, "preview");
        let (line, preview) = if !is_feed {
            (str_of(thread, "subject"), whole.as_str())
        } else if let Some((title, text)) = whole.split_once(" - ") {
            // The core joins the post's title and text like this.
            (title.to_string(), text)
        } else {
            (whole.clone(), "")
        };
        // On one line whatever breaks it has: a post's text keeps its own.
        let subject = label(&boards::one_line(&line), bold);
        subject.add_css_class("row-line");
        subject.set_hexpand(true);
        subject_line.append(&subject);
        let preview = boards::one_line(preview);
        let previewed = !preview.is_empty();
        // Without a line for it, the preview is after the subject.
        if previewed && !self.prefs.preview_line() {
            let start = subject.label().len() as u32;
            subject.set_label(&format!("{} - {preview}", subject.label()));
            let looks = gtk::pango::AttrList::new();
            let mut plain = gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Normal);
            plain.set_start_index(start);
            looks.insert(plain);
            let mut faint = gtk::pango::AttrInt::new_foreground_alpha(u16::MAX / 20 * 11);
            faint.set_start_index(start);
            looks.insert(faint);
            subject.set_attributes(Some(&looks));
        }
        let tags = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for tag in mail_actions::tags_on(std::slice::from_ref(thread))
            .iter()
            .take(3)
        {
            tags.append(&mail_actions::tag_pill(tag));
        }
        let tagged = tags.first_child().is_some();
        if unread > 0 {
            let badge = gtk::Label::new(Some(&unread.to_string()));
            badge.add_css_class("count-badge");
            badge.set_valign(gtk::Align::Center);
            subject_line.append(&badge);
        }

        let mut lines: Vec<gtk::Widget> = vec![subject_line.upcast()];
        if self.prefs.preview_line() && previewed {
            lines.push(label(&preview, &["caption", "dim-label"]).upcast());
        }
        if tagged {
            lines.push(tags.upcast());
        }
        if let Some(chips) = attachments::row_chips(thread) {
            lines.push(chips.upcast());
        }
        let card = Card {
            avatar,
            who,
            date: thread["date"].as_i64().unwrap_or(0),
            unread: unread > 0,
            lines,
            tooltip: boards::one_line(&line),
        };
        let row = self.card_row(thread, card, mixed);
        // What the looks of the row say, for who can't see them.
        let mut says = Vec::new();
        if unread > 0 {
            says.push(t("common.unread").to_string());
        }
        if starred {
            says.push(t("filters.starred").to_string());
        }
        says.extend([boards::one_line(&sender), boards::one_line(&line)]);
        if let Some(date) = thread["date"].as_i64().filter(|date| *date > 0) {
            says.push(short_date(date));
        }
        says.retain(|part| !part.is_empty());
        row.update_property(&[gtk::accessible::Property::Label(&says.join(", "))]);
        row
    }

    /// The row of a list, or the card on the board, of anything that opens as
    /// a conversation: mail, a feed or a chat.
    fn card_row(self: Rc<Self>, thread: &Value, card: Card, mixed: bool) -> gtk::ListBoxRow {
        let date = label(
            &if card.date > 0 {
                short_date(card.date)
            } else {
                String::new()
            },
            &["caption", "dim-label"],
        );
        date.set_ellipsize(gtk::pango::EllipsizeMode::None);
        if card.unread {
            date.add_css_class("accent");
        }
        date.set_valign(gtk::Align::Start);

        card.who.set_hexpand(true);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top.append(&card.who);
        top.append(&date);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&top);
        for line in &card.lines {
            text.append(line);
        }

        let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        if self.prefs.avatars() {
            card.avatar.set_valign(gtk::Align::Start);
            row_box.append(&card.avatar);
        }
        row_box.append(&text);
        // In a list of several accounts, whose it is.
        let content = if mixed {
            self.with_account_bar(&row_box, &str_of(thread, "account_id"))
        } else {
            row_box.upcast()
        };
        let row = gtk::ListBoxRow::builder().child(&content).build();
        row.set_tooltip_text(
            Some(&card.tooltip)
                .filter(|tip| !tip.is_empty())
                .map(|tip| tip.as_str()),
        );
        // A middle click opens the thread in a tab of its own, as in a browser.
        // (A double click keeps the following tab instead; see on_double_click.)
        let click = gtk::GestureClick::builder().button(2).build();
        let opener = self.clone();
        let opened = thread.clone();
        click.connect_pressed(move |_, _, _, _| {
            opener.clone().open_thread(opened.clone(), Target::NewTab);
        });
        row.add_controller(click);
        row
    }

    /// Draw the mail list again with what is being marked.
    pub(super) fn show_list_marked(self: &Rc<Self>) {
        let listed = self.shown_again(&self.listed.borrow(), &self.stored.borrow());
        self.listed.replace(listed);
        let shown = self.threads.borrow().clone();
        let threads = self.shown_again(&shown, &self.stored.borrow());
        if threads != shown {
            self.clone().fill_list(&self.thread_list, &shown, &threads);
            let emptied = threads.is_empty();
            self.threads.replace(threads);
            if emptied {
                self.stop_looking_further();
            }
        }
    }

    /// The same as `put_back`, for the mail list.
    pub(super) fn put_back_in_list(self: &Rc<Self>, ids: &[String]) {
        // What is stored is of the mail listed before the people.
        if self.people_shown().is_some() {
            return;
        }
        let stored = self.stored.borrow();
        let listed = stored.put_back(&self.listed.borrow(), ids);
        self.listed.replace(listed);
        let shown = self.threads.borrow().clone();
        let threads = stored.put_back(&shown, ids);
        drop(stored);
        if threads.len() > shown.len() {
            self.clone().fill_list(&self.thread_list, &shown, &threads);
            self.threads.replace(threads);
            self.stop_looking_further();
        }
    }

    /// Take off a list that isn't read again what its filter lets through no
    /// more, but for the conversation being read.
    pub(super) fn drop_unfit(self: &Rc<Self>) {
        let filter = self.list_filter.get();
        let starred = *self.folder.borrow() == Shown::Starred;
        let open = self.open_thread_id.borrow().clone();
        let fits = |thread: &Value| {
            people::is_no_thread(thread)
                || (filter.passes(thread) && (!starred || board::Filter::Starred.passes(thread)))
                || open.as_deref() == Some(&*str_of(thread, "thread_id"))
        };
        self.listed.borrow_mut().retain(&fits);
        let shown = self.threads.borrow().clone();
        let threads: Vec<Value> = shown.iter().filter(|one| fits(one)).cloned().collect();
        if threads.len() < shown.len() {
            self.clone().fill_list(&self.thread_list, &shown, &threads);
            self.threads.replace(threads);
            self.stop_looking_further();
        }
    }
}

/// Call `then` with the index of a row double-clicked in `list`.
pub fn on_double_click(list: &gtk::ListBox, then: impl Fn(usize) + 'static) {
    let click = gtk::GestureClick::new();
    let rows = list.downgrade();
    click.connect_pressed(move |_, presses, _, y| {
        if presses == 2
            && let Some(rows) = rows.upgrade()
            && let Some(row) = rows.row_at_y(y as i32)
        {
            then(row.index() as usize);
        }
    });
    list.add_controller(click);
}

/// The list as `now` has it, with the conversation `open` where `before` had
/// it, should it be gone: it no longer is what `filter` lets through.
fn keeping(before: &[Value], mut now: Vec<Value>, open: &str, filter: board::Filter) -> Vec<Value> {
    let is_open = |thread: &Value| str_of(thread, "thread_id") == open;
    if !now.iter().any(is_open)
        && let Some(at) = before.iter().position(is_open)
    {
        let mut thread = before[at].clone();
        match filter {
            board::Filter::Unread => thread["unread_count"] = json!(0),
            board::Filter::Starred => {
                thread["starred"] = json!(false);
                thread["has_starred_items"] = json!(false);
            }
            board::Filter::All => {}
        }
        now.insert(at.min(now.len()), thread);
    }
    now
}

/// The button beside the list's title: which conversations it shows.
pub(super) fn list_filter_button() -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .icon_name("view-more-horizontal-symbolic")
        .tooltip_text(t("crypto.peers.filter"))
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .margin_end(6)
        .build()
}

/// Whether a thread is a feed, or all of an account's feeds as one.
pub(super) fn is_feed_thread(thread: &Value) -> bool {
    // Mail has no such field; all feeds as one have it empty.
    thread["feed_url"].is_string()
}

/// Whom a thread is with, or the feed it is.
pub(super) fn thread_name(thread: &Value) -> String {
    if thread["all_feeds"] == true {
        return t("feeds.allArticles").to_string();
    }
    let name = str_of(thread, "from_name");
    if name.is_empty() {
        str_of(thread, "from_addr")
    } else {
        name
    }
}
