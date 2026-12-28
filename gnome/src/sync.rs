//! Syncing accounts and settings between devices, end-to-end encrypted,
//! through a folder something else syncs or a WebDAV server: the Sync page
//! of Preferences, and taking up what other devices changed, as in Meron.
//! Starting, joining and adding a device are in `sync_setup.rs`.

use super::i18n::{Msg, because, msg, plain, t, tf};
use super::keys::swap_rows;
use super::settings::{SettingsDialog, WeakSettingsDialog};
use super::{Window, ask, is_feeds, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// What can be synced: the core's name, ours, what it covers, and whether it
/// is part of the one before it.
struct Category {
    key: &'static str,
    title: Msg,
    hint: Msg,
}

const CATEGORIES: [Category; 12] = [
    Category {
        key: "mail_accounts",
        title: msg("settings.sections.mailAccounts"),
        hint: msg("sync.categories.mailAccountsHint"),
    },
    Category {
        key: "account_prefs",
        title: msg("sync.categories.accountPrefs"),
        hint: msg("sync.categories.accountPrefsHint"),
    },
    Category {
        key: "passwords",
        title: msg("sync.categories.passwords"),
        hint: msg("sync.categories.passwordsHint"),
    },
    Category {
        key: "dav_accounts",
        title: msg("sync.categories.davAccounts"),
        hint: msg("sync.categories.davAccountsHint"),
    },
    Category {
        key: "settings",
        title: msg("sync.categories.appSettings"),
        hint: msg("sync.categories.appSettingsHint"),
    },
    Category {
        key: "appearance",
        title: msg("settings.pages.appearance"),
        hint: msg("sync.categories.appearanceHint"),
    },
    Category {
        key: "rules",
        title: msg("rules.title"),
        hint: msg("sync.categories.rulesHint"),
    },
    Category {
        key: "rss",
        title: msg("sync.categories.rss"),
        hint: msg("sync.categories.rssHint"),
    },
    Category {
        key: "tasks",
        title: msg("tasks.title"),
        hint: msg("sync.categories.tasksHint"),
    },
    Category {
        key: "events",
        title: msg("sync.categories.localEvents"),
        hint: msg("sync.categories.localEventsHint"),
    },
    Category {
        key: "openpgp",
        title: msg("sync.categories.openpgp"),
        hint: msg("sync.categories.openpgpHint"),
    },
    Category {
        key: "pgp_own",
        title: msg("sync.categories.pgpOwnKeys"),
        hint: msg("sync.categories.pgpOwnKeysHint"),
    },
];

/// Whether `key` can take effect: some are part of others.
fn possible(choices: &Value, key: &str) -> bool {
    let any = |keys: &[&str]| keys.iter().any(|key| choices[*key] == true);
    match key {
        "account_prefs" => any(&["mail_accounts", "rss"]),
        "passwords" => any(&["mail_accounts", "dav_accounts", "settings"]),
        "appearance" => any(&["settings"]),
        "pgp_own" => any(&["openpgp"]),
        _ => true,
    }
}

fn in_effect(choices: &Value, key: &str) -> bool {
    choices[key] == true && possible(choices, key)
}

/// A device's name. One that has just joined hasn't said it yet, and has only
/// its id.
fn device_name(device: &Value) -> String {
    match str_of(device, "name") {
        name if name.is_empty() || device["device_id"] == name.as_str() => {
            t("sync.newDevice").into()
        }
        name => name,
    }
}

/// What some devices sync and others don't, a line each: it goes no further
/// than between those that do.
fn differences(devices: &[Value], own: &Value) -> Vec<String> {
    let active: Vec<(String, &Value)> = devices
        .iter()
        .filter(|device| device["pending"] != true)
        .map(|device| {
            let choices = if device["this_device"] == true {
                own
            } else {
                &device["choices"]
            };
            (device_name(device), choices)
        })
        .filter(|(_, choices)| choices.is_object())
        .collect();
    if active.len() < 2 {
        return Vec::new();
    }
    CATEGORIES
        .iter()
        .filter_map(|category| {
            let on: Vec<&str> = active
                .iter()
                .filter(|(_, choices)| in_effect(choices, category.key))
                .map(|(name, _)| name.as_str())
                .collect();
            let title = category.title;
            match on.as_slice() {
                [] => None,
                [_, ..] if on.len() == active.len() => None,
                [one] => Some(tf(
                    "sync.warnings.onlyOneDevice",
                    &[("category", &title), ("device", &one)],
                )),
                [all @ .., last] => Some({
                    let devices = tf(
                        "sync.warnings.pair",
                        &[("first", &all.join(", ")), ("second", &last)],
                    );
                    tf(
                        "sync.warnings.onlyBetween",
                        &[("category", &title), ("devices", &devices)],
                    )
                }),
            }
        })
        .collect()
}

/// How long ago `ms` was, in words.
fn ago(ms: u64, now: u64) -> String {
    match now.saturating_sub(ms) / 60_000 {
        0 => t("sync.time.justNow").into(),
        minutes @ 1..60 => tf("sync.time.minutesAgo", &[("count", &minutes)]),
        minutes @ 60..1440 => tf("sync.time.hoursAgo", &[("count", &(minutes / 60))]),
        minutes => tf("sync.time.daysAgo", &[("count", &(minutes / 1440))]),
    }
}

fn now() -> u64 {
    (glib::real_time() / 1000) as u64
}

/// A sync error in words: the core's, or ours for those people meet.
pub fn error_text(err: &str, kind: Option<&str>) -> String {
    let low = err.to_lowercase();
    let has = |part: &str| low.contains(part);
    let said = if kind == Some("auth") || has("webdav sign-in failed") {
        t("sync.webdav.authFailed")
    } else if kind == Some("unreachable") || has("can't reach the webdav server") {
        t("sync.webdav.unreachable")
    } else if has("webdav password is required") {
        t("sync.webdav.passwordRequired")
    } else if has("invalid webdav url") {
        t("sync.webdav.invalidUrl")
    } else if has("this join code uses webdav") {
        t("sync.join.requiresWebdav")
    } else if has("this join code requires a sync folder") {
        t("sync.join.requiresFolder")
    } else if has("webdav sync group folder not found") {
        t("sync.webdav.folderNotFound")
    } else if has("invalid sync join code") {
        t("sync.join.invalidCode")
    } else if has("no such file or directory") || has("folder not found") {
        t("sync.status.folderNotFound")
    } else {
        return err.to_string();
    };
    said.to_string()
}

/// How syncing goes, and whether that is a problem.
fn status_line(status: &Value, now: u64) -> (String, bool) {
    let error = str_of(status, "last_error");
    if status["removed"] == true {
        (t("sync.status.removed").into(), true)
    } else if !error.is_empty() {
        (error_text(&error, status["error_kind"].as_str()), true)
    } else if status["waiting_for_confirmation"] == true {
        let line = match status["waiting_for"].as_str().unwrap_or_default() {
            "" => t("sync.status.waitingForConfirmation").into(),
            device => tf("sync.status.waitingFor", &[("device", &device)]),
        };
        (line, false)
    } else {
        match status["last_sync_ms"].as_u64().unwrap_or(0) {
            0 => (t("settings.calendars.notSynced").into(), false),
            at => (
                tf("sync.status.syncedAt", &[("time", &ago(at, now))]),
                false,
            ),
        }
    }
}

/// How an account is known on every device: its address, or for feeds the id.
fn shared_id(account: &Value) -> String {
    let id = str_of(account, "id");
    if is_feeds(account) || account["engine"] == "rss" {
        return id;
    }
    match str_of(account, "email").trim().to_lowercase() {
        email if email.is_empty() => id,
        email => email,
    }
}

/// Whether removing `account` here takes it from the other devices too.
fn is_shared(account: &Value, status: &Value, choices: &Value) -> bool {
    let kind = if is_feeds(account) {
        "rss"
    } else {
        "mail_accounts"
    };
    let listed = || {
        let ids = choices["scope"]["accounts"].as_array();
        ids.is_some_and(|ids| ids.contains(&json!(shared_id(account))))
    };
    status["enabled"] == true
        && status["removed"] != true
        && account["id"] != "local"
        && choices[kind] == true
        && (choices["scope"]["all"] == true || listed())
}

/// The choices that go on without `account`, for removing it only here.
fn without(choices: &Value, account: &Value, here: &[Value], elsewhere: &[Value]) -> Value {
    let gone = shared_id(account);
    let mut ids: Vec<String> = if choices["scope"]["all"] == true {
        here.iter()
            .filter(|account| account["id"] != "local")
            .chain(elsewhere)
            .map(shared_id)
            .collect()
    } else {
        let listed = choices["scope"]["accounts"].as_array();
        let listed = listed.into_iter().flatten();
        listed
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect()
    };
    ids.retain(|id| *id != gone);
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    let mut next = choices.clone();
    next["scope"] = json!({ "all": false, "accounts": ids });
    next
}

/// What the window keeps about syncing.
#[derive(Default)]
pub struct Syncing {
    /// The open Sync page, told when something changed.
    changed: RefCell<Option<Rc<dyn Fn()>>>,
    /// A group was just joined: what comes in is worth a word.
    pub joining: Cell<bool>,
    /// The dialog showing a join code, closed once a device used it.
    pub inviting: RefCell<Option<adw::Dialog>>,
}

/// What removing a synced account does.
pub enum Removal {
    /// The account isn't synced: remove it, as always.
    Here,
    /// Remove it here and on the other devices.
    Everywhere,
    /// Stop syncing it first, with these choices.
    OnlyHere(Value),
    Canceled,
}

impl Window {
    /// Syncing went on, or stopped.
    pub fn sync_status(&self, _status: &Value) {
        let changed = self.syncing.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    /// Other devices changed things: show them.
    pub fn sync_applied(self: &Rc<Self>, detail: Value) {
        let has = |names: &[&str]| {
            let kinds = detail["kinds"].as_array().into_iter().flatten();
            let mut kinds = kinds.filter_map(Value::as_str);
            kinds.any(|kind| names.contains(&kind))
        };
        let count = |key: &str| detail[key].as_array().map_or(0, Vec::len);
        let (accounts, feeds) = (count("accounts"), count("feeds_refetched"));
        if (self.syncing.joining.take() || feeds > 0) && accounts + feeds > 0 {
            let mut said = Vec::new();
            match accounts {
                0 => {}
                many => said.push(tf("sync.joinSummary.accountsMerged", &[("count", &many)])),
            }
            match feeds {
                0 => {}
                many => said.push(tf("sync.joinSummary.feedsRefetched", &[("count", &many)])),
            }
            self.say_in_front(&said.join(". "));
        }
        let accounts_too = accounts > 0
            || has(&[
                "account",
                "account_prefs",
                "account_secret",
                "setting",
                "feed",
            ]);
        if has(&["task_list", "task"]) {
            self.tasks_changed();
        }
        if has(&["event", "dav_account", "dav_calendar", "setting"]) {
            self.dav_changed();
            self.calendar_changed();
        }
        if has(&["carddav_account", "carddav_book"]) {
            self.dav_changed();
            self.contacts_changed();
        }
        if has(&["pgp_peer", "pgp_verified", "pgp_account", "pgp_own"]) {
            self.keys_changed();
        }
        if !accounts_too {
            return;
        }
        let w = self.clone();
        glib::spawn_future_local(async move { w.accounts_reread().await });
    }

    /// Read the accounts again; what those gone since showed goes too.
    async fn accounts_reread(self: &Rc<Self>) {
        let ids = |w: &Window| -> Vec<String> {
            let accounts = w.accounts.borrow();
            accounts
                .iter()
                .map(|account| str_of(account, "id"))
                .collect()
        };
        let before = ids(self);
        self.read_accounts().await;
        let left = ids(self);
        for gone in before.iter().filter(|id| !left.contains(id)) {
            self.close_tabs_of(gone);
            self.leave_account(gone);
            if let Err(err) = self.ungrant_account(gone) {
                self.say(&plain(&err));
            }
        }
        self.clone().show_accounts();
    }

    /// Anything may be different, as after a backup was restored.
    pub async fn everything_changed(self: &Rc<Self>) {
        self.accounts_reread().await;
        // The core takes up a restored account's password as it first uses the
        // account, and until then says it has to sign in.
        let unsure: Vec<String> = {
            let accounts = self.accounts.borrow();
            let unsure = accounts
                .iter()
                .filter(|account| account["needs_reconnect"] == true);
            unsure.map(|account| str_of(account, "id")).collect()
        };
        if !unsure.is_empty() {
            for id in unsure {
                let _ = self
                    .core
                    .call("folders.list", json!({ "account": id }))
                    .await;
            }
            self.accounts_reread().await;
        }
        self.tasks_changed();
        self.dav_changed();
        self.calendar_changed();
        self.contacts_changed();
        self.keys_changed();
    }

    /// Ask how to remove an account other devices have too.
    pub async fn ask_removal(&self, over: &SettingsDialog, account: &Value) -> Removal {
        let call = |method: &'static str| self.core.call(method, json!({}));
        let status = match call("sync.status").await {
            Ok(status) => status,
            Err(err) => {
                self.say_in_front(&because(t("mobile.status.loadFailed"), &err));
                return Removal::Canceled;
            }
        };
        if status["enabled"] != true {
            return Removal::Here;
        }
        // Unread, they are taken for what sync starts with, all accounts: the
        // removal still goes to the other devices once sync works again.
        let read = call("sync.get_choices").await;
        let unread = read.as_ref().err().cloned();
        let known = unread.is_none();
        let choices = match read {
            Ok(answer) => answer["choices"].clone(),
            Err(_) => json!({ "mail_accounts": true, "rss": true, "scope": { "all": true } }),
        };
        if !is_shared(account, &status, &choices) {
            return Removal::Here;
        }
        let list = |answer: Result<Value, String>, key: &str| {
            let answer = answer.unwrap_or_default();
            answer[key].as_array().cloned().unwrap_or_default()
        };
        let devices = list(call("sync.devices").await, "devices");
        let elsewhere = list(call("sync.accounts_directory").await, "accounts");
        let others = devices
            .iter()
            .filter(|device| device["this_device"] != true && device["pending"] != true)
            .count();
        let mut body = match others {
            0 => t("sync.removeAccount.alsoRemovesStore").to_string(),
            many => tf("sync.removeAccount.alsoRemovesDevices", &[("count", &many)]),
        };
        if let Some(err) = unread {
            // Why it can't be removed only here.
            body.push_str("\n\n");
            body.push_str(&because(t("mail.toast.syncFailed"), &err));
        } else if choices["scope"]["all"] == true {
            body.push_str("\n\n");
            body.push_str(t("sync.removeAccount.switchesToSelected"));
        }
        let title = tf(
            "sync.removeDevice.title",
            &[("name", &str_of(account, "display_name"))],
        );
        let ask = adw::AlertDialog::new(Some(&title), Some(&body));
        ask.add_response("cancel", t("buttons.cancel"));
        // Only here takes a change to the choices.
        if known {
            ask.add_response("here", t("sync.removeAccount.onlyThisDevice"));
            ask.set_response_appearance("here", adw::ResponseAppearance::Destructive);
        }
        ask.add_response("all", t("sync.removeAccount.everywhere"));
        ask.set_response_appearance("all", adw::ResponseAppearance::Destructive);
        ask.set_close_response("cancel");
        ask.set_prefer_wide_layout(false);
        match ask.choose_future(Some(over.as_dialog())).await.as_str() {
            "all" => Removal::Everywhere,
            "here" => {
                let here = self.accounts.borrow().clone();
                Removal::OnlyHere(without(&choices, account, &here, &elsewhere))
            }
            _ => Removal::Canceled,
        }
    }

    // feature: sync.basic
    // feature: sync.choices
    pub fn sync_page(self: &Rc<Self>, dialog: &SettingsDialog) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::builder()
            .title(t("sync.title"))
            .name("sync")
            .icon_name("view-refresh-symbolic")
            .build();
        let section = |title: &str| {
            let group = adw::PreferencesGroup::builder()
                .title(title)
                .visible(false)
                .build();
            page.add(&group);
            Section {
                group,
                shown: RefCell::default(),
                rows: RefCell::default(),
            }
        };
        let this = Rc::new(Page {
            w: Rc::downgrade(self),
            dialog: dialog.downgrade(),
            loads: Cell::new(0),
            state: RefCell::default(),
            filling: Cell::new(false),
            setup: section(""),
            status: section(""),
            devices: section(t("sync.devices")),
            what: section(t("sync.whatToSync")),
            accounts: section(t("sync.accounts.scope")),
            forwarding: section(t("rules.title")),
            switches: RefCell::default(),
            scope: adw::ComboRow::builder()
                .title(t("sync.accounts.title"))
                .model(&gtk::StringList::new(&[
                    t("filters.all"),
                    t("common.selected"),
                ]))
                .build(),
        });
        this.fixed();
        this.load();
        let weak = Rc::downgrade(&this);
        self.syncing.changed.replace(Some(Rc::new(move || {
            if let Some(this) = weak.upgrade() {
                this.load();
            }
        })));
        // "3 minutes ago" goes on.
        let weak = Rc::downgrade(&this);
        glib::timeout_add_seconds_local(30, move || match weak.upgrade() {
            Some(this) => {
                this.draw();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        let (kept, w) = (RefCell::new(Some(this)), Rc::downgrade(self));
        dialog.on_page_leave(move || {
            kept.take();
            if let Some(w) = w.upgrade() {
                w.syncing.changed.take();
            }
        });
        page
    }
}

/// What the page shows, as last read.
#[derive(Default, Clone)]
struct State {
    status: Value,
    choices: Value,
    forwarding: Value,
    devices: Vec<Value>,
    elsewhere: Vec<Value>,
}

/// A group whose rows are drawn again only when what they show changed.
struct Section {
    group: adw::PreferencesGroup,
    shown: RefCell<String>,
    rows: RefCell<Vec<gtk::Widget>>,
}

impl Section {
    fn draw(&self, what: Value, rows: impl FnOnce() -> Vec<gtk::Widget>) {
        let what = what.to_string();
        if *self.shown.borrow() == what {
            return;
        }
        let new = rows();
        swap_rows(&self.group, self.rows.take(), &new);
        self.rows.replace(new);
        self.shown.replace(what);
    }
}

pub struct Page {
    w: Weak<Window>,
    dialog: WeakSettingsDialog,
    loads: Cell<u32>,
    state: RefCell<State>,
    filling: Cell<bool>,
    setup: Section,
    status: Section,
    devices: Section,
    what: Section,
    accounts: Section,
    forwarding: Section,
    switches: RefCell<Vec<(&'static str, adw::SwitchRow)>>,
    scope: adw::ComboRow,
}

impl Page {
    /// The rows that stay: setting up, a switch per category, and which
    /// accounts.
    fn fixed(self: &Rc<Self>) {
        self.setup
            .group
            .set_description(Some(t("sync.description")));
        for (title, join) in [(t("sync.enable"), false), (t("sync.join.title"), true)] {
            let row = adw::ButtonRow::builder().title(title).build();
            let this = Rc::downgrade(self);
            row.connect_activated(move |_| {
                let Some(this) = this.upgrade() else { return };
                if let (Some(w), Some(dialog)) = (this.w.upgrade(), this.dialog.upgrade()) {
                    let weak = Rc::downgrade(&this);
                    w.set_up_sync(&dialog, join, move || {
                        if let Some(this) = weak.upgrade() {
                            this.load();
                        }
                    });
                }
            });
            self.setup.group.add(&row);
        }
        for category in &CATEGORIES {
            let row = adw::SwitchRow::builder()
                .title(category.title.t())
                .subtitle(category.hint.t())
                .use_markup(false)
                .build();
            let (this, key) = (Rc::downgrade(self), category.key);
            row.connect_active_notify(move |row| {
                if let Some(this) = this.upgrade()
                    && !this.filling.get()
                {
                    this.switched(key, row.is_active());
                }
            });
            self.what.group.add(&row);
            self.switches.borrow_mut().push((category.key, row));
        }
        self.accounts.group.add(&self.scope);
        let this = Rc::downgrade(self);
        self.scope.connect_selected_notify(move |row| {
            let Some(this) = this.upgrade() else { return };
            if this.filling.get() {
                return;
            }
            let mut choices = this.state.borrow().choices.clone();
            let all = row.selected() == 0;
            let none = choices["scope"]["accounts"]
                .as_array()
                .is_none_or(Vec::is_empty);
            if !all && none {
                let w = this.w.upgrade();
                let own: Vec<String> = w
                    .map(|w| own_accounts(&w).iter().map(shared_id).collect())
                    .unwrap_or_default();
                choices["scope"]["accounts"] = json!(own);
            }
            choices["scope"]["all"] = json!(all);
            this.choose(choices);
        });
    }

    fn load(self: &Rc<Self>) {
        let started = self.loads.get() + 1;
        self.loads.set(started);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let call = |method: &'static str| w.core.call(method, json!({}));
            let status = match call("sync.status").await {
                Ok(status) => status,
                Err(err) => {
                    return w.say_in_front(&because(t("mobile.status.loadFailed"), &err));
                }
            };
            let mut state = State {
                status,
                ..this.state.borrow().clone()
            };
            if state.status["enabled"] == true {
                // Kept here, so read before what may ask the server.
                if let Ok(answer) = call("sync.get_choices").await {
                    state.choices = answer["choices"].clone();
                    state.forwarding = answer["forwarding_device"].clone();
                }
                if this.loads.get() == started {
                    this.state.replace(state.clone());
                    this.draw();
                }
                let list = |answer: &Value, key: &str| answer[key].as_array().cloned();
                if let Ok(answer) = call("sync.devices").await
                    && let Some(devices) = list(&answer, "devices")
                {
                    state.devices = devices;
                }
                if let Ok(answer) = call("sync.accounts_directory").await
                    && let Some(accounts) = list(&answer, "accounts")
                {
                    state.elsewhere = accounts;
                }
            } else {
                state.devices.clear();
                state.elsewhere.clear();
            }
            // A later look knows better.
            if this.loads.get() != started {
                return;
            }
            let joined = joined(&this.state.borrow().devices, &state.devices);
            if let Some(name) = joined {
                if let Some(dialog) = w.syncing.inviting.take() {
                    dialog.close();
                }
                w.say_in_front(&tf("chats.noticeJoined", &[("people", &name)]));
            }
            this.state.replace(state);
            this.draw();
        });
    }

    fn draw(self: &Rc<Self>) {
        let Some(w) = self.w.upgrade() else { return };
        let state = self.state.borrow().clone();
        let known = state.status.is_object();
        let on = state.status["enabled"] == true;
        self.setup.group.set_visible(known && !on);
        for section in [
            &self.status,
            &self.devices,
            &self.what,
            &self.accounts,
            &self.forwarding,
        ] {
            section.group.set_visible(on);
        }
        if !on {
            return;
        }
        let (line, problem) = status_line(&state.status, now());
        self.status.draw(json!([line, problem, state.status]), || {
            self.status_rows(&state.status, &line, problem)
        });
        let differ = differences(&state.devices, &state.choices);
        let times: Vec<String> = state.devices.iter().map(last_seen).collect();
        let settled =
            state.status["removed"] != true && state.status["waiting_for_confirmation"] != true;
        self.devices
            .draw(json!([state.devices, times, differ, settled]), || {
                self.device_rows(&state, &differ, settled)
            });
        self.filling.set(true);
        for (key, row) in self.switches.borrow().iter() {
            let possible = possible(&state.choices, key);
            row.set_sensitive(possible);
            row.set_active(possible && state.choices[*key] == true);
        }
        let all = state.choices["scope"]["all"] != false;
        self.scope.set_selected(u32::from(!all));
        self.filling.set(false);
        let own = own_accounts(&w);
        let shown: Vec<Value> = own
            .iter()
            .chain(&state.elsewhere)
            .map(|account| {
                json!([
                    shared_id(account),
                    account["display_name"],
                    account["device_name"]
                ])
            })
            .collect();
        self.accounts
            .draw(json!([all, state.choices["scope"], shown]), || {
                if all {
                    Vec::new()
                } else {
                    self.account_rows(&state, &own)
                }
            });
        let active: Vec<Value> = state
            .devices
            .iter()
            .filter(|device| device["pending"] != true)
            .cloned()
            .collect();
        self.forwarding.group.set_visible(!active.is_empty());
        let names: Vec<String> = active.iter().map(device_name).collect();
        self.forwarding.draw(json!([names, state.forwarding]), || {
            vec![self.forwarding_row(&active, &state.forwarding).upcast()]
        });
    }

    fn status_rows(self: &Rc<Self>, status: &Value, line: &str, problem: bool) -> Vec<gtk::Widget> {
        let webdav = status["transport_kind"] == "webdav";
        let place = str_of(status, if webdav { "webdav_url" } else { "folder_path" });
        let row = adw::ActionRow::builder()
            .title(line)
            .subtitle(match str_of(status, "webdav_username") {
                user if webdav => format!("{user} · {place}"),
                _ => place,
            })
            .use_markup(false)
            .subtitle_lines(2)
            .build();
        if problem {
            row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        }
        let now = gtk::Button::builder()
            .label(t("sync.syncNow"))
            .valign(gtk::Align::Center)
            .sensitive(status["removed"] != true)
            .build();
        let this = Rc::downgrade(self);
        now.connect_clicked(move |_| {
            if let Some(this) = this.upgrade() {
                this.run("sync.now", json!({}));
            }
        });
        row.add_suffix(&now);
        let mut rows: Vec<gtk::Widget> = vec![row.upcast()];
        if webdav {
            let password = adw::ButtonRow::builder()
                .title(t("sync.webdav.updatePassword"))
                .build();
            let this = Rc::downgrade(self);
            password.connect_activated(move |_| {
                if let Some(this) = this.upgrade() {
                    this.change_password();
                }
            });
            // feature: sync.webdav
            const PROXIES: [&str; 2] = ["global", "direct"];
            let at = usize::from(status["webdav_proxy"] == "direct");
            let this = Rc::downgrade(self);
            let proxy = ask::combo(
                t("settings.network.proxy"),
                t("sync.webdav.proxyHint"),
                &[
                    t("mobile.android.widgetColorsApp").into(),
                    t("settings.network.modeDirect").into(),
                ],
                at,
                move |at| {
                    let this = this.upgrade();
                    async move {
                        let params = json!({ "proxy": PROXIES[at] });
                        match this {
                            Some(this) => this.call("sync.set_webdav_proxy", params).await,
                            None => false,
                        }
                    }
                },
            );
            rows.extend([proxy.upcast(), password.upcast()]);
        }
        let off = adw::ButtonRow::builder()
            .title(t("sync.disable.confirm"))
            .build();
        off.add_css_class("destructive-action");
        let this = Rc::downgrade(self);
        off.connect_activated(move |_| {
            if let Some(this) = this.upgrade() {
                this.turn_off();
            }
        });
        rows.push(off.upcast());
        rows
    }

    fn turn_off(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let sure = ask::confirm(
                &w.front(),
                t("sync.disable.title"),
                t("sync.disable.message"),
                t("crypto.account.disable"),
                true,
            )
            .await;
            if sure {
                this.call("sync.disable", json!({})).await;
            }
        });
    }

    fn change_password(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let typed = ask::secret(
                &w.front(),
                t("sync.webdav.updatePassword"),
                "",
                t("accounts.fields.password"),
                t("buttons.save"),
                false,
            )
            .await;
            if let Some(password) = typed {
                this.call(
                    "sync.update_webdav_password",
                    json!({ "password": password }),
                )
                .await;
            }
        });
    }

    // feature: sync.pair
    fn device_rows(
        self: &Rc<Self>,
        state: &State,
        differ: &[String],
        settled: bool,
    ) -> Vec<gtk::Widget> {
        let mut rows: Vec<gtk::Widget> = Vec::new();
        for device in &state.devices {
            let name = device_name(device);
            let own = device["this_device"] == true;
            let row = adw::ActionRow::builder()
                .title(if own {
                    format!("{name} ({})", t("sync.setup.thisDevice"))
                } else {
                    name.clone()
                })
                .subtitle(last_seen(device))
                .use_markup(false)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(
                if device["platform"] == "mobile" {
                    "phone-symbolic"
                } else {
                    "computer-symbolic"
                },
            ));
            // Its own way out is turning sync off.
            if !own {
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text(t("sync.removeDevice.confirm"))
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .sensitive(state.status["removed"] != true)
                    .build();
                let (this, id) = (Rc::downgrade(self), str_of(device, "device_id"));
                remove.connect_clicked(move |_| {
                    if let Some(this) = this.upgrade() {
                        this.remove_device(id.clone(), name.clone());
                    }
                });
                row.add_suffix(&remove);
            }
            rows.push(row.upcast());
        }
        if !differ.is_empty() {
            let row = adw::ActionRow::builder()
                .title(t("sync.whatToSync"))
                .subtitle(differ.join("\n"))
                .use_markup(false)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("dialog-information-symbolic"));
            rows.push(row.upcast());
        }
        let add = adw::ButtonRow::builder()
            .title(t("sync.addDevice.button"))
            .start_icon_name("list-add-symbolic")
            .sensitive(settled)
            .build();
        let (this, webdav) = (
            Rc::downgrade(self),
            state.status["transport_kind"] == "webdav",
        );
        add.connect_activated(move |_| {
            let this = this.upgrade();
            if let Some(w) = this.and_then(|this| this.w.upgrade()) {
                w.invite_device(webdav);
            }
        });
        rows.push(add.upcast());
        rows
    }

    fn remove_device(self: &Rc<Self>, id: String, name: String) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let sure = ask::confirm(
                &w.front(),
                &tf("sync.removeDevice.title", &[("name", &name)]),
                &tf("sync.removeDevice.message", &[("name", &name)]),
                t("sync.removeDevice.action"),
                true,
            )
            .await;
            if sure
                && this
                    .call("sync.remove_device", json!({ "device_id": id }))
                    .await
            {
                w.say_in_front(&tf("sync.removeDevice.done", &[("name", &name)]));
            }
        });
    }

    fn account_rows(self: &Rc<Self>, state: &State, own: &[Value]) -> Vec<gtk::Widget> {
        let mut known: Vec<(String, String, String)> = own
            .iter()
            .map(|account| {
                let name = str_of(account, "display_name");
                (shared_id(account), name, str_of(account, "email"))
            })
            .collect();
        for account in &state.elsewhere {
            let id = shared_id(account);
            if known.iter().any(|(known, _, _)| *known == id) {
                continue;
            }
            let on = tf(
                "sync.accounts.onDevice",
                &[(
                    "device",
                    &device_name(&json!({
                        "name": account["device_name"],
                        "device_id": account["device_id"],
                    })),
                )],
            );
            let name = match str_of(account, "email") {
                email if email.is_empty() => id.clone(),
                email => email,
            };
            known.push((id, name, on));
        }
        if known.is_empty() {
            let row = adw::ActionRow::builder()
                .title(t("sync.accounts.empty"))
                .build();
            return vec![row.upcast()];
        }
        let ids = state.choices["scope"]["accounts"].clone();
        let mut rows: Vec<gtk::Widget> = known
            .into_iter()
            .map(|(id, name, hint)| {
                let on = ids.as_array().is_some_and(|ids| ids.contains(&json!(id)));
                let row = adw::SwitchRow::builder()
                    .title(name)
                    .subtitle(hint)
                    .use_markup(false)
                    .active(on)
                    .build();
                let this = Rc::downgrade(self);
                row.connect_active_notify(move |row| {
                    let Some(this) = this.upgrade() else { return };
                    let mut choices = this.state.borrow().choices.clone();
                    let Some(ids) = choices["scope"]["accounts"].as_array_mut() else {
                        return;
                    };
                    ids.retain(|known| known != &json!(id));
                    if row.is_active() {
                        ids.push(json!(id));
                    }
                    this.choose(choices);
                });
                row.upcast()
            })
            .collect();
        let hint = adw::ActionRow::builder()
            .subtitle(t("sync.accounts.newAccountsHint"))
            .build();
        rows.push(hint.upcast());
        rows
    }

    fn forwarding_row(self: &Rc<Self>, active: &[Value], chosen: &Value) -> adw::ComboRow {
        let ids: Vec<Value> = active
            .iter()
            .map(|device| device["device_id"].clone())
            .collect();
        let mut names: Vec<String> = active.iter().map(device_name).collect();
        let at = ids.iter().position(|id| id == chosen);
        // Chosen nowhere yet, or on a device that is gone.
        let blank = at.is_none();
        if blank {
            names.insert(0, t("settings.notificationActionsNone").into());
        }
        let this = Rc::downgrade(self);
        ask::combo(
            t("sync.forwarding.device"),
            t("sync.forwarding.hint"),
            &names,
            at.unwrap_or(0),
            move |picked| {
                let this = this.upgrade();
                let id = picked
                    .checked_sub(usize::from(blank))
                    .and_then(|at| ids.get(at).cloned());
                async move {
                    let (Some(this), Some(id)) = (this, id) else {
                        return false;
                    };
                    let choices = this.state.borrow().choices.clone();
                    let params = json!({ "choices": choices, "forwarding_device": id });
                    this.call("sync.set_choices", params).await
                }
            },
        )
    }

    /// A category was switched; those handing out secrets ask first.
    fn switched(self: &Rc<Self>, key: &'static str, on: bool) {
        let mut choices = self.state.borrow().choices.clone();
        if choices[key] == json!(on) {
            return;
        }
        choices[key] = json!(on);
        let question = match key {
            "passwords" if on => Some((
                t("sync.confirmPasswords.title"),
                t("sync.confirmPasswords.message"),
            )),
            "pgp_own" if on => Some((
                t("sync.confirmPgpOwn.title"),
                t("sync.confirmPgpOwn.message"),
            )),
            _ => None,
        };
        let Some((title, body)) = question else {
            return self.choose(choices);
        };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            if ask::confirm(&w.front(), title, body, t("sync.title"), false).await {
                this.choose(choices);
            } else {
                this.draw();
            }
        });
    }

    fn choose(self: &Rc<Self>, choices: Value) {
        // Shown at once, and what the next change starts from.
        // One being read now is from before it.
        self.loads.set(self.loads.get() + 1);
        self.state.borrow_mut().choices = choices.clone();
        self.draw();
        self.run("sync.set_choices", json!({ "choices": choices }));
    }

    fn run(self: &Rc<Self>, method: &'static str, params: Value) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            this.call(method, params).await;
        });
    }

    /// Ask the core, say what went wrong, and look again. Whether it took.
    async fn call(self: &Rc<Self>, method: &str, params: Value) -> bool {
        let Some(w) = self.w.upgrade() else {
            return false;
        };
        let result = w.core.call(method, params).await;
        if let Err(err) = &result {
            w.say_in_front(&error_text(err, None));
        }
        self.load();
        result.is_ok()
    }
}

/// The accounts here that can be synced.
fn own_accounts(w: &Window) -> Vec<Value> {
    let accounts = w.accounts.borrow();
    let mail = accounts.iter().filter(|account| account["id"] != "local");
    mail.cloned().collect()
}

fn last_seen(device: &Value) -> String {
    if device["pending"] == true {
        return t("sync.status.waitingForConfirmation").into();
    }
    match device["last_sync_ms"].as_u64().unwrap_or(0) {
        0 => t("settings.calendars.notSynced").into(),
        at => tf("sync.status.syncedAt", &[("time", &ago(at, now()))]),
    }
}

/// The device that joined since `before`, if one did.
fn joined(before: &[Value], after: &[Value]) -> Option<String> {
    let settled = |device: &&Value| device["pending"] != true;
    let known = |device: &Value| {
        let id = &device["device_id"];
        before
            .iter()
            .filter(settled)
            .any(|old| &old["device_id"] == id)
    };
    if before.is_empty() {
        return None;
    }
    after
        .iter()
        .filter(settled)
        .find(|device| !known(device))
        .map(device_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(on: &[&str]) -> Value {
        let mut all = json!({ "scope": { "all": true, "accounts": [] } });
        for category in &CATEGORIES {
            all[category.key] = json!(on.contains(&category.key));
        }
        all
    }

    #[test]
    fn a_part_needs_what_it_is_part_of() {
        assert!(!in_effect(&choices(&["passwords"]), "passwords"));
        assert!(in_effect(&choices(&["passwords", "settings"]), "passwords"));
        assert!(!in_effect(&choices(&["pgp_own"]), "pgp_own"));
        assert!(in_effect(&choices(&["tasks"]), "tasks"));
    }

    #[test]
    fn devices_that_differ_are_named() {
        let device = |name: &str, own: bool, on: &[&str]| json!({ "name": name, "this_device": own, "choices": choices(on) });
        let own = choices(&["tasks", "rules", "rss"]);
        let two = [
            device("Desk", true, &[]),
            device("Phone", false, &["tasks", "rss"]),
        ];
        assert_eq!(differences(&two, &own), ["Rules is only enabled on Desk."]);
        let three = [
            two[0].clone(),
            two[1].clone(),
            device("Laptop", false, &["rules", "rss"]),
        ];
        assert_eq!(
            differences(&three, &own),
            [
                "Rules only sync between Desk and Laptop.",
                "Tasks only sync between Desk and Phone."
            ]
        );
        assert!(differences(&two[..1], &own).is_empty());
    }

    #[test]
    fn time_passed_is_in_words() {
        let at = |seconds: u64| ago(1_000_000_000, 1_000_000_000 + seconds * 1000);
        assert_eq!(at(20), "just now");
        assert_eq!(at(60), "1 min ago");
        assert_eq!(at(3 * 3600), "3 hr ago");
        assert_eq!(at(49 * 3600), "2 days ago");
        assert_eq!(ago(2_000, 1_000), "just now");
    }

    #[test]
    fn the_status_says_the_worst_first() {
        let status = json!({
            "removed": false,
            "last_error": "x",
            "error_kind": "auth",
            "waiting_for_confirmation": true,
        });
        let (line, problem) = status_line(&status, 0);
        assert_eq!(line, "WebDAV sign-in failed");
        assert!(problem);
        let waiting = json!({ "waiting_for_confirmation": true, "waiting_for": "Phone" });
        assert_eq!(
            status_line(&waiting, 0),
            ("Waiting for Phone".into(), false)
        );
        assert_eq!(status_line(&json!({}), 0).0, "Not synced yet");
    }

    #[test]
    fn an_account_removed_only_here_leaves_the_others_synced() {
        let account = |email: &str| json!({ "id": email, "email": email });
        let here = [
            account("a@example.org"),
            account("B@example.org"),
            json!({ "id": "local" }),
        ];
        let elsewhere = [account("b@example.org"), account("c@example.org")];
        let next = without(&choices(&["mail_accounts"]), &here[0], &here, &elsewhere);
        assert_eq!(
            next["scope"],
            json!({ "all": false, "accounts": ["b@example.org", "c@example.org"] })
        );
    }

    #[test]
    fn only_synced_accounts_are_removed_elsewhere() {
        let on = json!({ "enabled": true });
        let account = json!({ "id": "a@example.org", "email": "a@example.org" });
        assert!(is_shared(&account, &on, &choices(&["mail_accounts"])));
        assert!(!is_shared(&account, &on, &choices(&["rss"])));
        assert!(!is_shared(
            &account,
            &json!({}),
            &choices(&["mail_accounts"])
        ));
        let local = json!({ "id": "local" });
        assert!(!is_shared(&local, &on, &choices(&["mail_accounts"])));
    }

    #[test]
    fn a_new_device_is_noticed_once_confirmed() {
        let device = |id: &str, pending: bool| json!({ "device_id": id, "pending": pending });
        let own = device("a", false);
        assert_eq!(joined(&[], std::slice::from_ref(&own)), None);
        let waiting = [own.clone(), device("b", true)];
        assert_eq!(joined(std::slice::from_ref(&own), &waiting), None);
        let there = [own, device("b", false)];
        assert_eq!(joined(&waiting, &there), Some("New device".into()));
        assert_eq!(joined(&there, &there), None);
    }
}
