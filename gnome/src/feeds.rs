//! Feed accounts: subscribing, what a feed's own menu does with it, and how
//! often feeds are checked and how much of them is kept.

use super::i18n::{because, plain, t, tf};
use super::menus::{self, Item};
use super::{Load, Mailbox, Window, ask, is_feeds, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::rc::Rc;

/// How often feeds can be checked, in minutes.
const INTERVALS: [u64; 8] = [5, 15, 30, 60, 180, 360, 720, 1440];

fn interval_name(minutes: u64) -> String {
    match minutes {
        1440 => t("calendar.repeat.daily").to_string(),
        minutes if minutes % 60 == 0 => tf("rules.duration.hours", &[("count", &(minutes / 60))]),
        minutes => tf("settings.calendars.minutes", &[("count", &minutes)]),
    }
}

/// How many of a feed's articles can be kept. 0 is all of them.
const LIMITS: [u64; 7] = [0, 50, 100, 200, 500, 1000, 5000];

fn limit_name(limit: u64) -> String {
    match limit {
        0 => t("feeds.settings.all").to_string(),
        n => format!("{}: {n}", t("feeds.settings.retention")),
    }
}

/// The limits offered, with `current` among them where it is another.
fn limits_with(current: u64) -> Vec<u64> {
    let mut limits = LIMITS.to_vec();
    if !limits.contains(&current) {
        limits.push(current);
        limits[1..].sort_unstable();
    }
    limits
}

/// Whether going from `old` to `new` drops articles already kept.
fn drops_articles(old: u64, new: u64) -> bool {
    new != 0 && (old == 0 || new < old)
}

/// The address to look for a feed at: people type them without the scheme.
fn feed_address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    Some(if typed.contains("://") {
        typed.to_string()
    } else {
        format!("https://{typed}")
    })
}

/// A small form over the window: its rows, and the button that sends it. The
/// dialog closes once `send` succeeds, and says so if it fails.
pub fn form<F: Future<Output = Result<(), String>> + 'static>(
    title: &str,
    action: &str,
    groups: &[&adw::PreferencesGroup],
    send: impl Fn() -> F + 'static,
) -> (adw::Dialog, gtk::Button) {
    let page = adw::PreferencesPage::new();
    for group in groups {
        page.add(*group);
    }
    let banner = adw::Banner::new("");
    let done = gtk::Button::builder()
        .label(action)
        .css_classes(["suggested-action"])
        .build();
    let cancel = gtk::Button::with_label(t("buttons.cancel"));
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&done);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.add_top_bar(&banner);
    view.set_content(Some(&page));
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(460)
        .child(&view)
        .build();
    crate::forms::ask_before_losing(&dialog, &page);
    let closing = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = closing.upgrade() {
            dialog.force_close();
        }
    });
    let shown = dialog.downgrade();
    done.connect_clicked(move |done| {
        let (sent, done, shown, banner) = (send(), done.downgrade(), shown.clone(), banner.clone());
        banner.set_revealed(false);
        if let Some(done) = done.upgrade() {
            done.set_sensitive(false);
        }
        glib::spawn_future_local(async move {
            let result = sent.await;
            if let Some(done) = done.upgrade() {
                done.set_sensitive(true);
            }
            match result {
                Ok(()) => {
                    if let Some(dialog) = shown.upgrade() {
                        dialog.force_close();
                    }
                }
                // Nothing to say: a question on the way was backed out of.
                Err(err) if err.is_empty() => {}
                Err(err) => {
                    banner.set_title(&err);
                    banner.set_revealed(true);
                }
            }
        });
    });
    crate::forms::submit_on_shortcut(&view, &done);
    (dialog, done)
}

/// Lets `button` be pressed only while `entry` holds an address.
fn needs_address(entry: &adw::EntryRow, button: &gtk::Button, optional: bool) {
    let ready = move |entry: &adw::EntryRow| {
        feed_address(&entry.text()).is_some() || (optional && entry.text().trim().is_empty())
    };
    button.set_sensitive(ready(entry));
    let weak = button.downgrade();
    entry.connect_changed(move |entry| {
        if let Some(button) = weak.upgrade() {
            button.set_sensitive(ready(entry));
        }
    });
    let weak = button.downgrade();
    entry.connect_entry_activated(move |_| {
        if let Some(button) = weak.upgrade() {
            button.emit_clicked();
        }
    });
}

fn address_row(optional: bool) -> adw::EntryRow {
    adw::EntryRow::builder()
        .title(if optional {
            t("accounts.fields.firstFeedUrl")
        } else {
            t("mcp.endpoint")
        })
        .input_purpose(gtk::InputPurpose::Url)
        .build()
}

impl Window {
    // feature: feeds.account
    /// Start a feed account, with a first feed or none.
    pub fn add_feed_account(self: &Rc<Self>) {
        let name = adw::EntryRow::builder()
            .title(t("feeds.name"))
            .text(t("sync.categories.rss"))
            .build();
        let address = address_row(true);
        let group = adw::PreferencesGroup::builder()
            .description(t("feeds.urlHint"))
            .build();
        group.add(&name);
        group.add(&address);
        let w = self.clone();
        let typed = address.clone();
        let (dialog, add) = form(
            t("accounts.providers.rssDescription"),
            t("common.add"),
            &[&group],
            move || {
                let params = json!({
                    "feed_url": feed_address(&typed.text()).unwrap_or_default(),
                    "display_name": name.text().trim(),
                });
                let w = w.clone();
                async move {
                    let added = w.core.call("account.addRss", params).await?;
                    let account = &added["account"];
                    let label = str_of(account, "display_name");
                    if w.settings_open() {
                        w.say_in_front(&tf("mobile.status.accountAdded", &[("account", &label)]));
                    } else {
                        w.mailbox.replace(Mailbox::Account {
                            id: str_of(account, "id"),
                            name: label,
                            feeds: true,
                        });
                        // The folder open was another account's.
                        w.folder.replace(super::Shown::Role(&super::FOLDERS[0]));
                        w.account_folders.replace(None);
                        w.show_board(false);
                    }
                    w.clone().load_accounts();
                    Ok(())
                }
            },
        );
        needs_address(&address, &add, true);
        dialog.present(Some(&self.window));
        address.grab_focus();
    }

    // feature: feeds.add
    /// Subscribe to one more feed in the account shown.
    pub fn add_feed(self: &Rc<Self>) {
        let shown = self.mailbox.borrow().clone();
        let Mailbox::Account {
            id, feeds: true, ..
        } = shown
        else {
            return self.add_feed_account();
        };
        let address = address_row(false);
        let group = adw::PreferencesGroup::builder()
            .description(t("feeds.urlHint"))
            .build();
        group.add(&address);
        // Filed in the folder on screen.
        let folder = match &*self.folder.borrow() {
            super::Shown::Own { name, .. } => Some(name.clone()),
            _ => None,
        };
        let (w, typed) = (self.clone(), address.clone());
        let title = t("feeds.actions.addToAccount");
        let (dialog, add) = form(title, t("common.add"), &[&group], move || {
            let mut params = json!({
                "account_id": id,
                "feed_url": feed_address(&typed.text()).unwrap_or_default(),
            });
            if let Some(folder) = &folder {
                params["folder"] = json!(folder);
            }
            let w = w.clone();
            async move {
                let added = w.core.call("rss.addFeed", params).await?;
                w.clone().load_threads(Load::Show);
                w.say(&match str_of(&added, "feed_title") {
                    title if title.is_empty() => t("feeds.added").to_string(),
                    title => tf("mobile.status.accountAdded", &[("account", &title)]),
                });
                Ok(())
            }
        });
        needs_address(&address, &add, false);
        dialog.present(Some(&self.window));
        address.grab_focus();
    }

    // feature: feeds.manage
    // feature: feeds.folders
    /// What can be done with one feed, beside its name.
    pub fn feed_menu(self: &Rc<Self>, thread: &Value) -> gtk::MenuButton {
        gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(t("common.more"))
            .valign(gtk::Align::Center)
            .popover(&menus::popover(&self.feed_items(thread)))
            .css_classes(["flat", "circular"])
            .build()
    }

    /// The same for the menu of its row or card, in groups.
    pub fn feed_items(self: &Rc<Self>, thread: &Value) -> menus::Groups {
        let item = |icon, text: &str, run: fn(Rc<Window>, Value)| {
            let (w, thread) = (Rc::downgrade(self), thread.clone());
            Item::new(icon, text, move || {
                if let Some(w) = w.upgrade() {
                    run(w, thread.clone());
                }
            })
        };
        let edit = vec![
            item(
                "document-edit-symbolic",
                t("folders.rename.confirmButton"),
                Window::rename_feed,
            ),
            item(
                "emblem-system-symbolic",
                t("settings.label"),
                Window::feed_settings,
            ),
            item(
                "edit-copy-symbolic",
                t("common.copy"),
                Window::copy_feed_address,
            ),
        ];
        let mut places = vec![item(
            "folder-symbolic",
            t("feeds.folder"),
            Window::file_feed,
        )];
        if !self.other_feed_accounts(thread).is_empty() {
            places.push(item(
                "go-jump-symbolic",
                t("threads.actions.moveTo"),
                Window::move_feed,
            ));
        }
        let gone = item(
            "user-trash-symbolic",
            t("feeds.actions.deleteFeed"),
            Window::remove_feed,
        );
        vec![edit, places, vec![gone.danger()]]
    }

    /// The other feed accounts, by ID and name.
    fn other_feed_accounts(&self, thread: &Value) -> Vec<(String, String)> {
        self.accounts
            .borrow()
            .iter()
            .filter(|account| is_feeds(account) && account["id"] != thread["account_id"])
            .map(|account| (str_of(account, "id"), str_of(account, "display_name")))
            .collect()
    }

    /// Run a change to a feed, then draw the list and its folders again.
    async fn change_feed(self: &Rc<Self>, method: &str, params: Value, done: &str) -> bool {
        match self.core.call(method, params).await {
            Ok(_) => {
                self.say(done);
                self.clone().reload_folders();
                self.clone().reload_quiet();
                true
            }
            Err(err) => {
                self.say(&because(t("feeds.settings.saveFailed"), &err));
                false
            }
        }
    }

    fn rename_feed(self: Rc<Self>, thread: Value) {
        glib::spawn_future_local(async move {
            let old = str_of(&thread, "from_name");
            let Some(title) = ask::text(
                &self.window,
                t("mobile.actions.renameFeed"),
                "",
                t("feeds.name"),
                &old,
                t("folders.rename.confirmButton"),
            )
            .await
            else {
                return;
            };
            let params = json!({ "thread_id": thread["thread_id"], "title": title });
            let done = tf("folders.rename.done", &[("folder", &title)]);
            self.change_feed("rss.renameFeed", params, &done).await;
        });
    }

    fn file_feed(self: Rc<Self>, thread: Value) {
        glib::spawn_future_local(async move {
            let params = json!({ "account": thread["account_id"], "refresh": false });
            let listed = match self.core.call("folders.list", params).await {
                Ok(listed) => listed,
                Err(err) => return self.say(&plain(&err)),
            };
            let own: Vec<String> = listed["folders"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|folder| str_of(folder, "role") == "folder")
                .map(|folder| str_of(folder, "name"))
                .collect();
            let mut names = vec![t("feeds.folderPlaceholder").to_string()];
            names.extend(own.iter().cloned());
            names.push(t("folders.newFolderOrLabel").to_string());
            let title = t("feeds.folder");
            let now = str_of(&thread, "folder_id");
            // In the inbox, which lists every feed, its folder isn't told.
            let at = own.iter().position(|name| *name == now).map(|at| at + 1);
            let Some(picked) = ask::choose(
                &self.window,
                title,
                "",
                &names,
                at,
                t("contacts.moveNoteConfirmLabel"),
            )
            .await
            else {
                return;
            };
            let folder = if picked == 0 {
                String::new()
            } else if let Some(folder) = own.get(picked - 1) {
                folder.clone()
            } else {
                match ask::text(
                    &self.window,
                    t("folders.newFolderOrLabel"),
                    "",
                    t("feeds.name"),
                    "",
                    t("settings.calendars.create"),
                )
                .await
                {
                    Some(name) => name,
                    None => return,
                }
            };
            let params = json!({ "thread_id": thread["thread_id"], "folder": folder });
            let done = if folder.is_empty() {
                t("feeds.folderPlaceholder").to_string()
            } else {
                tf("common.movedTo", &[("place", &folder)])
            };
            self.change_feed("rss.setFeedFolder", params, &done).await;
        });
    }

    fn move_feed(self: Rc<Self>, thread: Value) {
        glib::spawn_future_local(async move {
            let others = self.other_feed_accounts(&thread);
            let names: Vec<String> = others.iter().map(|(_, name)| name.clone()).collect();
            let title = t("threads.actions.moveTo");
            let hint = "";
            let Some(picked) = ask::choose(
                &self.window,
                title,
                hint,
                &names,
                None,
                t("contacts.moveNoteConfirmLabel"),
            )
            .await
            else {
                return;
            };
            let (id, name) = &others[picked];
            let params = json!({ "thread_id": thread["thread_id"], "target_account_id": id });
            let done = tf("common.movedTo", &[("place", &name)]);
            if self.change_feed("rss.moveFeed", params, &done).await {
                // Its ID there is another.
                self.close_tabs(|open| thread["thread_id"] == open);
            }
        });
    }

    fn copy_feed_address(self: Rc<Self>, thread: Value) {
        self.window
            .clipboard()
            .set_text(&str_of(&thread, "feed_url"));
        self.say(t("common.copied"));
    }

    fn remove_feed(self: Rc<Self>, thread: Value) {
        glib::spawn_future_local(async move {
            let name = str_of(&thread, "from_name");
            let title = tf("sync.removeDevice.title", &[("name", &name)]);
            let body = t("feeds.deleteHint");
            if !ask::confirm(
                &self.window,
                &title,
                body,
                t("feeds.actions.deleteFeed"),
                true,
            )
            .await
            {
                return;
            }
            let params = json!({ "thread_id": thread["thread_id"] });
            let done = t("feeds.toast.feedRemoved");
            if self.change_feed("rss.removeFeed", params, done).await {
                self.close_tabs(|open| thread["thread_id"] == open);
            }
        });
    }

    // feature: feeds.settings
    /// What one feed takes in and how much of it is kept.
    fn feed_settings(self: Rc<Self>, thread: Value) {
        glib::spawn_future_local(async move {
            let id = str_of(&thread, "thread_id");
            let read = json!({ "thread_id": id });
            let now = match self.core.call("rss.feedSettings", read).await {
                Ok(now) => now,
                Err(err) => {
                    return self.say(&because(t("mobile.status.loadFailed"), &err));
                }
            };
            let filters = adw::PreferencesGroup::builder()
                .title(t("feeds.settings.articles"))
                .description(t("feeds.settings.filterHint"))
                .build();
            let allow = adw::EntryRow::builder()
                .title(t("feeds.settings.allowlist"))
                .text(str_of(&now, "title_allowlist"))
                .build();
            let block = adw::EntryRow::builder()
                .title(t("feeds.settings.blocklist"))
                .text(str_of(&now, "title_blocklist"))
                .build();
            filters.add(&allow);
            filters.add(&block);
            let kept = adw::PreferencesGroup::new();
            let whole = adw::SwitchRow::builder()
                .title(t("feeds.settings.offline"))
                .subtitle("")
                .active(now["fetch_full_article"] == true)
                .build();
            let default = self
                .account(&str_of(&thread, "account_id"))
                .and_then(|account| account["rss_retention_limit"].as_u64())
                .unwrap_or(0);
            let own = now["retention_limit"].as_u64();
            let limits = limits_with(own.unwrap_or(0));
            let mut names = vec![tf(
                "calendar.alert.default",
                &[("value", &limit_name(default))],
            )];
            names.extend(limits.iter().map(|limit| limit_name(*limit)));
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let at = own.and_then(|own| limits.iter().position(|limit| *limit == own));
            let keep = adw::ComboRow::builder()
                .title(t("feeds.settings.retention"))
                .subtitle(t("feeds.settings.retentionHint"))
                .model(&gtk::StringList::new(&names))
                .selected(at.map_or(0, |at| at as u32 + 1))
                .build();
            kept.add(&whole);
            kept.add(&keep);
            let title = str_of(&thread, "from_name");
            let w = self.clone();
            let (dialog, _) = form(&title, t("buttons.save"), &[&filters, &kept], move || {
                let limit = (keep.selected() as usize)
                    .checked_sub(1)
                    .map(|at| limits[at]);
                let params = json!({
                    "thread_id": id,
                    "settings": {
                        "title_allowlist": allow.text().trim(),
                        "title_blocklist": block.text().trim(),
                        "fetch_full_article": whole.is_active(),
                        "retention_limit": limit,
                    },
                });
                let w = w.clone();
                async move {
                    w.core.call("rss.feedSettings", params).await?;
                    w.clone().reload_quiet();
                    Ok(())
                }
            });
            dialog.present(Some(&self.window));
        });
    }

    /// How a feed account is checked and kept, and its list of feeds as a
    /// file.
    pub fn feeds_group(self: &Rc<Self>, account: &Value) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(t("sync.categories.rss"))
            .build();
        let id = str_of(account, "id");

        // feature: feeds.interval
        let minutes = account["rss_sync_interval_minutes"].as_u64().unwrap_or(60);
        let mut intervals: Vec<(u64, String)> = INTERVALS
            .iter()
            .map(|minutes| (*minutes, interval_name(*minutes)))
            .collect();
        if !intervals.iter().any(|(known, _)| *known == minutes) {
            intervals.push((
                minutes,
                tf("settings.calendars.minutes", &[("count", &minutes)]),
            ));
            intervals.sort();
        }
        let names: Vec<String> = intervals.iter().map(|(_, name)| name.clone()).collect();
        let at = intervals.iter().position(|(known, _)| *known == minutes);
        let (weak, of) = (Rc::downgrade(self), id.clone());
        group.add(&ask::combo(
            t("settings.pollInterval"),
            "",
            &names,
            at.unwrap_or(0),
            move |picked| {
                let (w, params) = (
                    weak.upgrade(),
                    json!({ "id": of, "minutes": intervals[picked].0 }),
                );
                async move {
                    match w {
                        Some(w) => w.set_account("account.setRSSSyncInterval", params).await,
                        None => false,
                    }
                }
            },
        ));

        let limit = account["rss_retention_limit"].as_u64().unwrap_or(0);
        let limits = limits_with(limit);
        let names: Vec<String> = limits.iter().map(|limit| limit_name(*limit)).collect();
        let at = limits.iter().position(|known| *known == limit);
        let (weak, of) = (Rc::downgrade(self), id.clone());
        group.add(&ask::combo(
            t("settings.account.rssRetention"),
            t("feeds.settings.retentionHint"),
            &names,
            at.unwrap_or(0),
            move |picked| {
                let (w, id, limit) = (weak.upgrade(), of.clone(), limits[picked]);
                async move {
                    match w {
                        Some(w) => w.keep_articles(&id, limit).await,
                        None => false,
                    }
                }
            },
        ));

        // feature: feeds.opml
        for (title, export) in [(t("common.import"), false), (t("common.export"), true)] {
            let row = adw::ButtonRow::builder().title(title).build();
            let (w, account) = (Rc::downgrade(self), account.clone());
            row.connect_activated(move |_| {
                let Some(w) = w.upgrade() else { return };
                let account = account.clone();
                glib::spawn_future_local(async move {
                    if export {
                        w.export_feeds(&account).await;
                    } else {
                        w.import_feeds(&account).await;
                    }
                });
            });
            group.add(&row);
        }
        group
    }

    /// Change how many articles each feed keeps, asking first when that drops
    /// some already here.
    async fn keep_articles(self: &Rc<Self>, id: &str, limit: u64) -> bool {
        let old = self
            .account(id)
            .and_then(|account| account["rss_retention_limit"].as_u64())
            .unwrap_or(0);
        if drops_articles(old, limit) {
            let body = t("settings.account.rssRetentionConfirmMessage");
            let title = t("settings.account.rssRetentionConfirmTitle");
            if !ask::confirm(
                &self.front(),
                title,
                body,
                t("settings.account.rssRetentionConfirm"),
                true,
            )
            .await
            {
                return false;
            }
        }
        let params = json!({ "id": id, "limit": limit });
        let held = self.set_account("account.setRSSRetention", params).await;
        self.clone().reload_quiet();
        held
    }

    async fn import_feeds(self: &Rc<Self>, account: &Value) {
        let kinds = ["opml", "xml"];
        let Some(path) = ask::open_file(&self.window, t("common.import"), "OPML", &kinds).await
        else {
            return;
        };
        let result = match ask::read_text(&path).await {
            Ok(opml) => {
                let params = json!({ "opml": opml, "account": account["id"] });
                self.core.call("rss.importOpml", params).await
            }
            Err(err) => Err(err),
        };
        match result {
            Ok(result) => {
                self.say_in_front(&match result["imported"].as_u64().unwrap_or(0) {
                    0 => t("feeds.toast.noNewFeedsToImport").to_string(),
                    n => tf("feeds.toast.importedFeeds", &[("count", &n)]),
                });
                // Their articles come with the first check.
                let params = json!({ "account_id": account["id"] });
                let _ = self.core.call("mail.sync", params).await;
                self.clone().reload_quiet();
            }
            Err(err) => self.say_in_front(&because(t("feeds.toast.importFailed"), &err)),
        }
    }

    async fn export_feeds(self: &Rc<Self>, account: &Value) {
        let name = ask::file_name(&str_of(account, "display_name"), "opml");
        let Some(path) = ask::save_as(&self.window, t("common.export"), &name).await else {
            return;
        };
        let params = json!({ "account": account["id"] });
        let result = match self.core.call("rss.exportOpml", params).await {
            Ok(result) => ask::write_file(&path, str_of(&result, "opml").into_bytes(), false).await,
            Err(err) => Err(err),
        };
        self.say_in_front(&match result {
            Ok(()) => t("feeds.toast.feedsExported").to_string(),
            Err(err) => because(t("feeds.toast.exportFailed"), &err),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_gets_its_scheme() {
        assert_eq!(
            feed_address(" example.com/feed "),
            Some("https://example.com/feed".into())
        );
        assert_eq!(feed_address("http://a"), Some("http://a".into()));
        assert_eq!(feed_address("two words"), None);
        assert_eq!(feed_address(" "), None);
    }

    #[test]
    fn a_limit_set_elsewhere_is_offered_too() {
        assert_eq!(limits_with(100), LIMITS);
        assert_eq!(limits_with(75)[..4], [0, 50, 75, 100]);
    }

    #[test]
    fn only_a_lower_limit_drops_articles() {
        assert!(drops_articles(0, 100));
        assert!(drops_articles(200, 100));
        assert!(!drops_articles(100, 200));
        assert!(!drops_articles(100, 0));
    }
}
