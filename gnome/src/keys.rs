//! OpenPGP keys: an account's own, made or brought along, exported and
//! deleted; and checking that someone else's key is theirs, or finding it
//! online, as in Meron. Passphrases pass through and are never kept.

use super::i18n::{because, plain, t, tf};
use super::{Window, ask, str_of};
use adw::prelude::*;
use base64::Engine as _;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The shortest passphrase an exported secret key takes.
const SHORTEST: usize = 8;

/// A fingerprint's hex digits, the form two are compared in.
fn bare(fingerprint: &str) -> String {
    fingerprint
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect::<String>()
        .to_uppercase()
}

/// A fingerprint in groups of four, the way people read them aloud.
pub fn grouped(fingerprint: &str) -> String {
    bare(fingerprint)
        .as_bytes()
        .chunks(4)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether what was pasted is the key's whole fingerprint.
fn matches(pasted: &str, fingerprint: &str) -> bool {
    let pasted = bare(pasted);
    pasted.len() >= 32 && pasted == bare(fingerprint)
}

/// Whom a key says it belongs to.
pub fn owner(key: &Value) -> String {
    for list in ["user_ids", "emails"] {
        if let Some(first) = key[list][0].as_str().filter(|first| !first.is_empty()) {
            return first.to_string();
        }
    }
    grouped(&str_of(key, "fingerprint"))
}

/// Why a key can't be used.
pub fn unusable(key: &Value) -> Option<&'static str> {
    Some(match key["unusable"].as_str()? {
        "revoked" => t("crypto.account.unusable.revoked"),
        "expired" => t("crypto.account.unusable.expired"),
        "no_encryption_key" => t("crypto.account.unusable.no_encryption_key"),
        "secret_on_card" => t("crypto.account.unusable.secret_on_card"),
        _ => t("crypto.account.unusable.invalid_bindings"),
    })
}

/// The account's addresses that none of its keys lists.
fn uncovered(account: &Value, state: &Value) -> Vec<String> {
    let mut listed: Vec<String> = Vec::new();
    let mut list = |addresses: &Value| {
        for address in addresses.as_array().into_iter().flatten() {
            listed.push(address.as_str().unwrap_or_default().trim().to_lowercase());
        }
    };
    list(&state["key"]["emails"]);
    for used in state["used_for"]
        .as_object()
        .into_iter()
        .flat_map(|used| used.values())
    {
        list(used);
    }
    let aliases = account["aliases"].as_array().into_iter().flatten();
    std::iter::once(str_of(account, "email"))
        .chain(aliases.map(|alias| str_of(alias, "email")))
        .filter(|address| address.contains('@') && !listed.contains(&address.trim().to_lowercase()))
        .collect()
}

pub fn copy_button(text: &str, tooltip: &str) -> gtk::Button {
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let text = text.to_string();
    copy.connect_clicked(move |copy| copy.clipboard().set_text(&text));
    copy
}

/// A key's fingerprint, to read out or copy.
pub fn print_row(title: &str, fingerprint: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(grouped(fingerprint))
        .use_markup(false)
        .css_classes(["property"])
        .build();
    row.add_suffix(&copy_button(
        &grouped(fingerprint),
        t("crypto.account.copyFingerprint"),
    ));
    row
}

/// Draw a group's rows anew. The focus goes along, to the row in the same
/// place: left to a row that goes, it would jump to the top of the page, and
/// the page with it.
pub fn swap_rows(group: &adw::PreferencesGroup, old: Vec<gtk::Widget>, new: &[gtk::Widget]) {
    let focused = old
        .iter()
        .position(|row| row.has_focus() || row.focus_child().is_some());
    for row in new {
        group.add(row);
    }
    if let Some(row) = focused.and_then(|at| new.get(at).or(new.last())) {
        row.grab_focus();
    }
    for row in old {
        group.remove(&row);
    }
}

type Watch = Rc<dyn Fn()>;

/// Who hears when keys change.
#[derive(Default)]
pub struct Watches(RefCell<Vec<Weak<dyn Fn()>>>);

impl Watches {
    /// Tell `watch`, for as long as its owner keeps it.
    pub fn add(&self, watch: &Watch) {
        let mut watches = self.0.borrow_mut();
        watches.retain(|old| old.strong_count() > 0);
        watches.push(Rc::downgrade(watch));
    }

    pub fn tell(&self) {
        let watches: Vec<Watch> = self.0.borrow().iter().filter_map(Weak::upgrade).collect();
        for watch in watches {
            watch();
        }
    }
}

/// An account's encryption settings, drawn again as its keys change.
struct OwnKey {
    w: Weak<Window>,
    account: String,
    group: glib::WeakRef<adw::PreferencesGroup>,
    rows: RefCell<Vec<gtk::Widget>>,
}

impl Window {
    /// Tell `watch` when keys change, for as long as its owner keeps it.
    pub fn watch_keys(&self, watch: &Watch) {
        self.key_watches.add(watch);
    }

    /// A key was added, verified or removed: what shows or uses them looks
    /// again.
    pub fn keys_changed(&self) {
        self.key_watches.tell();
    }

    // feature: pgp.enable
    /// Turn encryption on for `account`, with a new key or one the user has.
    pub fn set_up_encryption(self: &Rc<Self>, account: &str) {
        let (w, id) = (self.clone(), account.to_string());
        glib::spawn_future_local(async move {
            let Some(account) = w.account(&id) else {
                return;
            };
            let email = str_of(&account, "email");
            let aliases: Vec<String> = account["aliases"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|alias| str_of(alias, "email"))
                .collect();
            let mut body = format!(
                "{}\n\n{}",
                tf("crypto.enable.question", &[("address", &email)]),
                t("crypto.enable.otherDevices")
            );
            if !aliases.is_empty() {
                body.push_str("\n\n");
                body.push_str(&tf(
                    "crypto.enable.aliases",
                    &[("addresses", &aliases.join(", "))],
                ));
            }
            let ask = adw::AlertDialog::new(Some(t("crypto.enable.title")), Some(&body));
            ask.add_responses(&[
                ("new", t("crypto.enable.create")),
                ("own", t("crypto.enable.useExisting")),
                ("cancel", t("buttons.cancel")),
            ]);
            ask.set_response_appearance("new", adw::ResponseAppearance::Suggested);
            ask.set_close_response("cancel");
            ask.set_prefer_wide_layout(false);
            match ask.choose_future(Some(&w.front())).await.as_str() {
                "new" => {
                    let params = json!({ "account": id });
                    match w.core.call("pgp.account.create", params).await {
                        Ok(_) => {
                            w.keys_changed();
                            w.say_in_front(t("crypto.enable.done"));
                        }
                        Err(err) => w.say_in_front(&because(t("crypto.keyFailed"), &err)),
                    }
                }
                "own" => w.import_own_key(&id, false).await,
                _ => {}
            }
        });
    }

    // feature: pgp.keys
    /// Use a key from a file for `account`; with `add`, beside the one it
    /// has, for another of its addresses.
    async fn import_own_key(self: &Rc<Self>, account: &str, add: bool) {
        let Some(path) = ask::open_file(&self.window, t("crypto.enable.pickTitle"), "", &[]).await
        else {
            return;
        };
        let data = match ask::read_bytes(&path).await {
            Ok(data) => base64::engine::general_purpose::STANDARD.encode(data),
            Err(err) => {
                return self.say_in_front(&because(t("mobile.status.loadFailed"), &err));
            }
        };
        let mut params = json!({ "account": account, "data_b64": data, "add": add });
        let mut tried = false;
        loop {
            let answer = match self
                .core
                .call("pgp.account.importKey", params.clone())
                .await
            {
                Ok(answer) => answer["result"].clone(),
                Err(err) => {
                    return self.say_in_front(&because(t("crypto.keyFailed"), &err));
                }
            };
            let front = self.front();
            let said = match answer["status"].as_str().unwrap_or_default() {
                "imported" => {
                    self.keys_changed();
                    if add {
                        t("crypto.enable.added").to_string()
                    } else if answer["address_matches"] == false {
                        t("crypto.addressNotInKey").to_string()
                    } else {
                        t("crypto.enable.done").to_string()
                    }
                }
                "choose" => {
                    let keys = answer["keys"].as_array().cloned().unwrap_or_default();
                    let names: Vec<String> = keys.iter().map(owner).collect();
                    let picked = ask::choose(
                        &front,
                        t("crypto.enable.pickTitle"),
                        t("crypto.enable.pickKey"),
                        &names,
                        None,
                        t("crypto.enable.unlock"),
                    )
                    .await;
                    let Some(key) = picked.and_then(|at| keys.get(at)) else {
                        return;
                    };
                    params["fingerprint"] = key["fingerprint"].clone();
                    continue;
                }
                "needs_passphrase" => {
                    let hint = if tried {
                        t("crypto.enable.wrongPassphrase").to_string()
                    } else {
                        t("crypto.enable.passphraseOnce").to_string()
                    };
                    let given = ask::secret(
                        &front,
                        t("crypto.enable.passphrase"),
                        &hint,
                        t("crypto.enable.passphrase"),
                        t("crypto.enable.unlock"),
                        false,
                    )
                    .await;
                    let Some(given) = given else { return };
                    tried = true;
                    params["passphrase"] = json!(given);
                    continue;
                }
                "needs_backup_code" => {
                    let hint = if answer["wrong"] == true {
                        t("crypto.enable.wrongBackupCode")
                    } else {
                        t("crypto.enable.backupCodeFor")
                    };
                    let given = ask::text(
                        &front,
                        t("crypto.enable.backupCode"),
                        hint,
                        t("crypto.enable.backupCode"),
                        "",
                        t("crypto.enable.unlock"),
                    )
                    .await;
                    let Some(given) = given else { return };
                    params["backup_code"] = json!(given);
                    continue;
                }
                "on_card" => t("crypto.account.unusable.secret_on_card").into(),
                "no_secret_key" => t("crypto.enable.noSecretKey").into(),
                "no_matching_address" => t("crypto.enable.noMatchingAddress").into(),
                "in_other_account" => t("crypto.enable.inOtherAccount").into(),
                other => because(t("crypto.keyFailed"), &other),
            };
            return self.say_in_front(&said);
        }
    }

    pub fn encryption_group(self: &Rc<Self>, account: &Value) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(t("crypto.account.title"))
            .description(t("crypto.account.switchHint"))
            .build();
        let own = Rc::new(OwnKey {
            w: Rc::downgrade(self),
            account: str_of(account, "id"),
            group: group.downgrade(),
            rows: RefCell::default(),
        });
        own.load();
        let watch: Watch = Rc::new(move || own.load());
        self.watch_keys(&watch);
        // Kept for as long as the group is.
        group.connect_destroy(move |_| {
            let _ = &watch;
        });
        group
    }

    fn say_failed(&self, what: &str, result: Result<Value, String>) -> bool {
        match result {
            Ok(_) => true,
            Err(err) => {
                self.say_in_front(&format!("{what}: {err}"));
                false
            }
        }
    }

    async fn export_key(self: &Rc<Self>, account: &Value, secret: bool) {
        let mut params = json!({ "account": account["id"] });
        let method = if secret {
            let hint = t("crypto.account.exportSecretWarning");
            let title = t("crypto.account.exportSecret");
            let Some(given) =
                ask::new_passphrase(&self.front(), title, hint, t("common.export")).await
            else {
                return;
            };
            if given.chars().count() < SHORTEST {
                return self.say_in_front(t("crypto.account.passphraseTooShort"));
            }
            params["passphrase"] = json!(given);
            "pgp.account.exportSecret"
        } else {
            "pgp.account.exportPublic"
        };
        let armored = match self.core.call(method, params).await {
            Ok(answer) => str_of(&answer, "armored"),
            Err(err) => {
                return self.say_in_front(&because(t("mail.toast.exportFailed"), &err));
            }
        };
        let kind = if secret { "secret" } else { "public" };
        let name = ask::file_name(&format!("{}-{kind}", str_of(account, "email")), "asc");
        let Some(path) = ask::save_as(&self.window, t("common.export"), &name).await else {
            return;
        };
        match ask::write_file(&path, armored.into_bytes(), secret).await {
            Ok(()) => self.say_in_front(t("crypto.account.exported")),
            Err(err) => self.say_in_front(&because(t("mail.toast.exportFailed"), &err)),
        }
    }

    // feature: pgp.peers
    /// Compare the key of `addr` with its owner's, and mark it verified.
    /// `account`'s own fingerprint is shown too, for them to compare.
    pub fn verify_key(self: &Rc<Self>, addr: &str, name: &str, fingerprint: &str, account: &str) {
        let (w, addr, name) = (self.clone(), addr.to_string(), name.to_string());
        let (fingerprint, account) = (fingerprint.to_string(), account.to_string());
        glib::spawn_future_local(async move {
            let own = if account.is_empty() {
                String::new()
            } else {
                w.core
                    .call("pgp.account.state", json!({ "account": account }))
                    .await
                    .map(|state| str_of(&state["key"], "fingerprint"))
                    .unwrap_or_default()
            };
            let prints = adw::PreferencesGroup::builder()
                .description(glib::markup_escape_text(&tf(
                    "crypto.verify.howTo",
                    &[("sender", &name)],
                )))
                .build();
            prints.add(&print_row(
                &tf("crypto.verify.theirs", &[("sender", &name)]),
                &fingerprint,
            ));
            if !own.is_empty() {
                prints.add(&print_row(t("crypto.verify.yours"), &own));
            }
            let compared = adw::SwitchRow::builder()
                .title(t("crypto.verify.compared"))
                .build();
            let pasted = adw::EntryRow::builder()
                .title(tf("crypto.verify.paste", &[("sender", &name)]))
                .use_markup(false)
                .build();
            let how = adw::PreferencesGroup::new();
            how.add(&compared);
            how.add(&pasted);
            let (sending, wanted, switch, entry) = (
                w.clone(),
                fingerprint.clone(),
                compared.clone(),
                pasted.clone(),
            );
            let (dialog, done) = crate::feeds::form(
                t("crypto.verifyKey"),
                t("crypto.verify.confirm"),
                &[&prints, &how],
                {
                    let name = name.clone();
                    move || {
                        let given = entry.text().to_string();
                        let confirm = if given.trim().is_empty() {
                            wanted.clone()
                        } else {
                            given
                        };
                        let agreed = switch.is_active() || matches(&confirm, &wanted);
                        let (w, addr, name, wanted) =
                            (sending.clone(), addr.clone(), name.clone(), wanted.clone());
                        async move {
                            if !agreed {
                                return Err(String::new());
                            }
                            let params = json!({
                                "addr": addr,
                                "fingerprint": wanted,
                                "confirm": confirm,
                                "verified": true,
                            });
                            w.core.call("pgp.peers.setVerified", params).await?;
                            w.keys_changed();
                            w.say_in_front(&tf("crypto.verify.done", &[("sender", &name)]));
                            Ok(())
                        }
                    }
                },
            );
            crate::forms::submit_on_shortcut(&dialog, &done);
            let check = {
                let (ask, own_one) = (
                    tf("crypto.verify.paste", &[("sender", &name)]),
                    tf("crypto.verify.pastedOwn", &[("sender", &name)]),
                );
                let (switch, entry, done) =
                    (compared.downgrade(), pasted.downgrade(), done.downgrade());
                move || {
                    let (Some(switch), Some(entry), Some(done)) =
                        (switch.upgrade(), entry.upgrade(), done.upgrade())
                    else {
                        return;
                    };
                    let given = entry.text();
                    let right = matches(&given, &fingerprint);
                    // A few characters are someone still typing.
                    let wrong = !right && given.trim().chars().count() >= 8;
                    entry.remove_css_class("error");
                    entry.remove_css_class("success");
                    let title = if right {
                        entry.add_css_class("success");
                        t("crypto.verify.matches")
                    } else if wrong && !own.is_empty() && matches(&given, &own) {
                        entry.add_css_class("error");
                        &own_one
                    } else if wrong {
                        entry.add_css_class("error");
                        t("crypto.verify.mismatch")
                    } else {
                        &ask
                    };
                    entry.set_title(title);
                    switch.set_sensitive(!wrong);
                    done.set_sensitive(!wrong && (right || switch.is_active()));
                }
            };
            check();
            let check = Rc::new(check);
            let on_text = check.clone();
            pasted.connect_changed(move |_| on_text());
            compared.connect_active_notify(move |_| check());
            dialog.present(Some(&w.front()));
        });
    }

    // feature: pgp.lookup
    /// Look for the keys of `addresses` online. Only ever because the user
    /// asked: the servers learn whom they write to.
    pub fn look_up_keys(self: &Rc<Self>, addresses: &[String]) {
        let page = adw::PreferencesPage::builder()
            .description(t("crypto.lookup.note"))
            .build();
        for address in addresses {
            let group = adw::PreferencesGroup::builder()
                .title(glib::markup_escape_text(address))
                .build();
            let wait = adw::ActionRow::builder()
                .title(t("crypto.lookup.searching"))
                .build();
            wait.add_prefix(&adw::Spinner::new());
            group.add(&wait);
            page.add(&group);
            let (w, address, group) = (self.clone(), address.clone(), group.downgrade());
            glib::spawn_future_local(async move {
                let answer = w.core.call("pgp.lookup", json!({ "addr": address })).await;
                let Some(group) = group.upgrade() else { return };
                group.remove(&wait);
                match answer {
                    Ok(answer) => w.show_found(&group, &address, &answer),
                    Err(err) => group.add(&said(t("mobile.status.loadFailed"), &err)),
                }
            });
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&page));
        adw::Dialog::builder()
            .title(t("crypto.lookup.title"))
            .content_width(480)
            .content_height(420)
            .child(&view)
            .build()
            .present(Some(&self.front()));
    }

    fn show_found(self: &Rc<Self>, group: &adw::PreferencesGroup, address: &str, answer: &Value) {
        let names = |key: &str, field: &str| -> String {
            let list = answer[key].as_array().into_iter().flatten();
            let names: Vec<String> = list
                .map(|item| match item.as_str() {
                    Some(name) => name.to_string(),
                    None => str_of(item, field),
                })
                .collect();
            names.join(", ")
        };
        let found = answer["found"].as_array().cloned().unwrap_or_default();
        if found.is_empty() {
            group.add(&said(
                &tf(
                    "crypto.lookup.nothing",
                    &[("sources", &names("searched", ""))],
                ),
                "",
            ));
        }
        let added = Rc::new(Cell::new(false));
        for one in &found {
            let source = &one["source"];
            let from = if source["kind"] == "wkd" {
                t("crypto.lookup.fromWkd").to_string()
            } else if one["verified"] == true {
                tf(
                    "crypto.lookup.fromVerified",
                    &[("server", &source_name(source))],
                )
            } else {
                tf(
                    "crypto.lookup.fromUnverified",
                    &[("server", &source_name(source))],
                )
            };
            let fingerprint = str_of(&one["info"], "fingerprint");
            let row = adw::ActionRow::builder()
                .title(grouped(&fingerprint))
                .subtitle(&from)
                .use_markup(false)
                .build();
            let take = gtk::Button::builder()
                .label(t("crypto.lookup.use"))
                .valign(gtk::Align::Center)
                .build();
            let (w, address, one, added) = (
                self.clone(),
                address.to_string(),
                one.clone(),
                added.clone(),
            );
            take.connect_clicked(move |take| {
                if added.replace(true) {
                    return;
                }
                take.set_sensitive(false);
                let (w, take, added) = (w.clone(), take.clone(), added.clone());
                let params = json!({
                    "addr": address,
                    "data_b64": one["data_b64"],
                    "source": one["source"]["kind"],
                });
                glib::spawn_future_local(async move {
                    match w.core.call("pgp.lookup.add", params).await {
                        Ok(_) => {
                            take.set_label(t("crypto.lookup.used"));
                            w.keys_changed();
                        }
                        Err(err) => {
                            added.set(false);
                            take.set_sensitive(true);
                            w.say_in_front(&plain(&err));
                        }
                    }
                });
            });
            row.add_suffix(&take);
            group.add(&row);
        }
        // What it told of keys known already.
        let updated = answer["updated"].as_array().cloned().unwrap_or_default();
        for key in &updated {
            group.add(&if key["unusable"] == "revoked" {
                said(
                    t("crypto.account.unusable.revoked"),
                    t("crypto.lookup.updatedRevoked"),
                )
            } else {
                said(t("crypto.lookup.updatedRenewed"), &owner(key))
            });
        }
        if !updated.is_empty() {
            self.keys_changed();
        }
        let failed = names("failed", "source");
        if !failed.is_empty() {
            group.add(&said(t("profiles.failed"), &failed));
        }
    }
}

/// Where a key was looked for, by name.
pub fn source_name(source: &Value) -> String {
    if source["kind"] == "wkd" {
        return t("crypto.sources.kind.wkd").into();
    }
    str_of(source, "url")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_string()
}

fn said(title: &str, more: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(more)
        .use_markup(false)
        .build()
}

impl OwnKey {
    fn load(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let params = json!({ "account": this.account });
            let state = w.core.call("pgp.account.state", params).await;
            let (Some(group), Some(account)) = (this.group.upgrade(), w.account(&this.account))
            else {
                return;
            };
            let rows = match &state {
                Ok(state) => this.draw(&account, state),
                Err(err) => vec![said(t("mobile.status.loadFailed"), err).upcast()],
            };
            swap_rows(&group, this.rows.take(), &rows);
            this.rows.replace(rows);
        });
    }

    fn act(self: &Rc<Self>, row: &adw::ButtonRow, run: impl Fn(Rc<Window>, Rc<OwnKey>) + 'static) {
        let this = Rc::downgrade(self);
        row.connect_activated(move |_| {
            if let Some(this) = this.upgrade()
                && let Some(w) = this.w.upgrade()
            {
                run(w, this);
            }
        });
    }

    fn draw(self: &Rc<Self>, account: &Value, state: &Value) -> Vec<gtk::Widget> {
        let mut rows: Vec<gtk::Widget> = Vec::new();
        let enabled = state["enabled"] == true;
        let key = &state["key"];
        let has_key = key.is_object();
        let switch = adw::SwitchRow::builder()
            .title(t("crypto.account.switch"))
            .active(enabled)
            .build();
        let this = Rc::downgrade(self);
        switch.connect_active_notify(move |switch| {
            if let Some(this) = this.upgrade() {
                this.turn(switch.is_active(), has_key);
            }
        });
        rows.push(switch.upcast());
        if has_key && enabled {
            let sign = adw::SwitchRow::builder()
                .title(t("crypto.account.signPlain"))
                .subtitle(t("crypto.account.signPlainHint"))
                .active(state["sign_plain"] == true)
                .build();
            let this = Rc::downgrade(self);
            sign.connect_active_notify(move |sign| {
                let Some(this) = this.upgrade() else { return };
                let on = sign.is_active();
                glib::spawn_future_local(async move {
                    let Some(w) = this.w.upgrade() else { return };
                    // feature: pgp.sign-plain
                    let params = json!({ "account": this.account, "sign": on });
                    let result = w.core.call("pgp.account.setSignPlain", params).await;
                    w.say_failed(t("accounts.toast.failedToUpdateSetting"), result);
                    w.keys_changed();
                });
            });
            rows.push(sign.upcast());
        }
        if has_key {
            let more = adw::ExpanderRow::builder()
                .title(t("crypto.account.yourKey"))
                .subtitle(grouped(&str_of(key, "fingerprint")))
                .build();
            more.add_suffix(&copy_button(
                &grouped(&str_of(key, "fingerprint")),
                t("crypto.account.copyFingerprint"),
            ));
            if let Some(why) = unusable(key) {
                more.add_row(&said(why, t("crypto.account.replaceHint")));
            }
            let missing = uncovered(account, state);
            if !missing.is_empty() {
                more.add_row(&said(
                    &tf(
                        "crypto.account.missingAddresses",
                        &[("addresses", &missing.join(", "))],
                    ),
                    "",
                ));
            }
            let button = |title: &str| {
                let row = adw::ButtonRow::builder().title(title).build();
                more.add_row(&row);
                row
            };
            for (title, secret) in [
                (t("crypto.account.exportPublic"), false),
                (t("crypto.account.exportSecret"), true),
            ] {
                let account = account.clone();
                self.act(&button(title), move |w, _| {
                    let account = account.clone();
                    glib::spawn_future_local(async move {
                        w.export_key(&account, secret).await;
                    });
                });
            }
            self.act(&button(t("crypto.account.replace")), |w, this| {
                w.set_up_encryption(&this.account);
            });
            self.act(&button(t("crypto.account.addKey")), |w, this| {
                glib::spawn_future_local(async move {
                    w.import_own_key(&this.account, true).await;
                });
            });
            let delete = button(t("crypto.account.delete"));
            delete.add_css_class("destructive-action");
            let fingerprint = str_of(key, "fingerprint");
            self.act(&delete, move |w, this| this.delete(w, &fingerprint));
            rows.push(more.upcast());
        }
        // These outlive the key above: deleting it promotes none of them.
        for other in state["previous"].as_array().into_iter().flatten() {
            let fingerprint = str_of(other, "fingerprint");
            let used: Vec<&str> = state["used_for"][&fingerprint]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let title = if used.is_empty() {
                t("crypto.account.previousKey").to_string()
            } else {
                tf(
                    "crypto.account.aliasKey",
                    &[("addresses", &used.join(", "))],
                )
            };
            let row = said(&title, &grouped(&fingerprint));
            if let Some(why) = unusable(other).filter(|_| !used.is_empty()) {
                row.set_subtitle(&format!("{}\n{why}", grouped(&fingerprint)));
            }
            let delete = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text(t("crypto.account.delete"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let this = Rc::downgrade(self);
            delete.connect_clicked(move |_| {
                if let Some(this) = this.upgrade()
                    && let Some(w) = this.w.upgrade()
                {
                    this.delete(w, &fingerprint);
                }
            });
            row.add_suffix(&delete);
            rows.push(row.upcast());
        }
        rows
    }

    /// The switch was turned. It shows what holds once that is settled.
    fn turn(self: &Rc<Self>, on: bool, has_key: bool) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let params = json!({ "account": this.account });
            if on {
                // A key kept from before goes on being used.
                if has_key {
                    let result = w.core.call("pgp.account.enable", params).await;
                    if matches!(&result, Ok(answer) if answer["enabled"] == true) {
                        return w.keys_changed();
                    }
                }
                w.set_up_encryption(&this.account);
            } else {
                let sure = ask::confirm(
                    &w.front(),
                    t("crypto.account.disableTitle"),
                    t("crypto.account.disableMessage"),
                    t("crypto.account.disable"),
                    false,
                )
                .await;
                if sure {
                    let result = w.core.call("pgp.account.disable", params).await;
                    if w.say_failed(t("accounts.toast.failedToUpdateSetting"), result) {
                        return w.keys_changed();
                    }
                }
            }
            this.load();
        });
    }

    fn delete(self: &Rc<Self>, w: Rc<Window>, fingerprint: &str) {
        let params = json!({ "account": self.account, "fingerprint": fingerprint });
        glib::spawn_future_local(async move {
            let sure = ask::confirm(
                &w.front(),
                t("crypto.account.deleteTitle"),
                t("crypto.account.deleteMessage"),
                t("buttons.delete"),
                true,
            )
            .await;
            if sure {
                let result = w.core.call("pgp.account.deleteKey", params).await;
                w.say_failed(t("notification.deleteFailed"), result);
                w.keys_changed();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINT: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn fingerprints_match_however_they_are_written() {
        assert!(grouped(PRINT).starts_with("0123 4567 89AB CDEF"));
        assert!(matches(&grouped(PRINT), PRINT));
        assert!(matches(&PRINT.replace("ab", "AB:"), PRINT));
        assert!(!matches("0123 4567", PRINT), "only its beginning");
        assert!(!matches("", ""));
    }

    #[test]
    fn addresses_without_a_key_are_named() {
        let account = json!({
            "email": "Ann@example.org",
            "aliases": [{ "email": "sales@example.org" }, { "email": "desk@example.org" }],
        });
        let state = json!({
            "key": { "emails": ["ann@example.org"] },
            "used_for": { "F1": ["sales@example.org"] },
        });
        assert_eq!(uncovered(&account, &state), ["desk@example.org"]);
    }

    #[test]
    fn a_key_goes_by_its_owner() {
        let key = json!({ "user_ids": ["Ann <ann@example.org>"], "fingerprint": PRINT });
        assert_eq!(owner(&key), "Ann <ann@example.org>");
        assert_eq!(owner(&json!({ "fingerprint": PRINT })), grouped(PRINT));
    }
}
