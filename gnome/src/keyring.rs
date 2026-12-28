//! The Encryption page of Preferences: when to encrypt, other people's keys,
//! brought in from a file, checked and removed, and where keys are looked
//! up, as in Meron.

use super::i18n::{because, plain, t, tf};
use super::keys::{owner, print_row, source_name, swap_rows, unusable};
use super::lock::WHEN_POSSIBLE;
use super::settings::SettingsDialog;
use super::{Window, ask, str_of};
use adw::prelude::*;
use base64::Engine as _;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// How a key came here.
fn origin(source: &str) -> &'static str {
    match source {
        "autocrypt" => t("crypto.peers.source.autocrypt"),
        "gossip" => t("crypto.peers.source.gossip"),
        "attachment" => t("crypto.peers.source.attachment"),
        "wkd" => t("crypto.peers.source.wkd"),
        "keyserver" => t("crypto.peers.source.keyserver"),
        _ => "imported",
    }
}

/// What importing a file would do, a line each.
fn preview_lines(preview: &Value) -> Vec<String> {
    let count = |key: &str| preview[key].as_array().map_or(0, Vec::len);
    let skipped = |reason: &str| {
        let list = preview["skipped"].as_array().into_iter().flatten();
        list.filter(|key| key["reason"] == reason).count()
    };
    let names = |key: &str| {
        let list = preview[key].as_array().into_iter().flatten();
        list.filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (expired, revoked) = (skipped("expired"), skipped("revoked"));
    let other = count("skipped") - expired - revoked;
    let unreadable = preview["unreadable"].as_u64().unwrap_or(0) as usize;
    let mut lines = Vec::new();
    let mut say = |many: usize, key: &str| {
        if many > 0 {
            lines.push(tf(key, &[("count", &many)]));
        }
    };
    say(count("ready"), "crypto.peers.ready");
    say(count("already_present"), "crypto.peers.alreadyPresent");
    say(expired, "crypto.peers.skippedExpired");
    say(revoked, "crypto.peers.skippedRevoked");
    say(other, "crypto.peers.skippedOther");
    say(unreadable, "crypto.peers.unreadable");
    // Said of what is still to be done, and only once it is asked for.
    if count("updates") > 0 {
        lines.push(because(t("crypto.peers.applyUpdates"), &count("updates")));
    }
    let replaced = names("replaces_unverified");
    if !replaced.is_empty() {
        lines.push(tf("crypto.peers.replaces", &[("addresses", &replaced)]));
    }
    let conflicts = names("conflicts_with_verified");
    if !conflicts.is_empty() {
        lines.push(because(t("crypto.peers.conflict"), &conflicts));
    }
    lines
}

/// A keyserver's address from what was typed.
fn server_url(typed: &str) -> Option<String> {
    let host = typed.trim();
    let host = ["https://", "hkps://", "hkp://"]
        .iter()
        .find_map(|scheme| host.strip_prefix(scheme))
        .unwrap_or(host)
        .trim_end_matches('/');
    let fine = !host.is_empty() && !host.contains(char::is_whitespace) && !host.contains("://");
    fine.then(|| format!("https://{host}"))
}

struct Page {
    w: Weak<Window>,
    people: glib::WeakRef<adw::PreferencesGroup>,
    servers: glib::WeakRef<adw::PreferencesGroup>,
    search: gtk::SearchEntry,
    people_rows: RefCell<Vec<(String, gtk::Widget)>>,
    server_rows: RefCell<Vec<gtk::Widget>>,
}

impl Window {
    /// Read whether to encrypt by default, which is on until switched off.
    pub async fn read_lock_pref(&self) {
        let params = json!({ "keys": [WHEN_POSSIBLE] });
        if let Ok(prefs) = self.core.call("app.prefsGet", params).await {
            self.locks_when_possible
                .set(prefs["prefs"][WHEN_POSSIBLE] != false);
        }
    }

    pub fn encryption_page(self: &Rc<Self>, dialog: &SettingsDialog) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::builder()
            .title(t("crypto.account.title"))
            .name("encryption")
            .icon_name("channel-secure-symbolic")
            .build();
        let writing = adw::PreferencesGroup::builder()
            .description(t("crypto.peers.intro"))
            .build();
        let possible = adw::SwitchRow::builder()
            .title(t("crypto.prefs.encryptWhenPossible"))
            .subtitle(t("crypto.prefs.encryptWhenPossibleHint"))
            .active(self.locks_when_possible.get())
            .build();
        let w = Rc::downgrade(self);
        possible.connect_active_notify(move |row| {
            let (w, on) = (w.upgrade(), row.is_active());
            glib::spawn_future_local(async move {
                if let Some(w) = w
                    && w.set_pref(WHEN_POSSIBLE, json!(on)).await
                {
                    w.locks_when_possible.set(on);
                }
            });
        });
        writing.add(&possible);
        let people = adw::PreferencesGroup::builder()
            .title(t("crypto.peers.listTitle"))
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text(t("crypto.peers.filter"))
            .margin_bottom(12)
            .visible(false)
            .build();
        people.add(&search);
        let servers = adw::PreferencesGroup::builder()
            .title(t("crypto.sources.title"))
            .build();
        for group in [&writing, &people, &servers] {
            page.add(group);
        }

        let this = Rc::new(Page {
            w: Rc::downgrade(self),
            people: people.downgrade(),
            servers: servers.downgrade(),
            search,
            people_rows: RefCell::default(),
            server_rows: RefCell::default(),
        });
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let button = |icon: &str, tooltip: &str| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tooltip)
                .css_classes(["flat"])
                .build();
            header.append(&button);
            button
        };
        let weak = Rc::downgrade(self);
        button("system-search-symbolic", t("crypto.lookup.title")).connect_clicked(move |_| {
            let Some(w) = weak.upgrade() else { return };
            glib::spawn_future_local(async move {
                let hint = t("crypto.lookup.note");
                let place = "name@example.com";
                let given = ask::text(
                    &w.front(),
                    t("crypto.lookup.title"),
                    hint,
                    place,
                    "",
                    t("crypto.lookup.action"),
                )
                .await;
                if let Some(address) = given.map(|given| given.trim().to_lowercase()) {
                    if address.contains('@') {
                        w.look_up_keys(&[address]);
                    } else {
                        w.say_in_front(t("mobile.status.enterEmailFirst"));
                    }
                }
            });
        });
        let weak = Rc::downgrade(self);
        button("document-open-symbolic", t("crypto.peers.import")).connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.import_keys();
            }
        });
        people.set_header_suffix(Some(&header));
        let weak = Rc::downgrade(&this);
        this.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.filter();
            }
        });
        this.load_people();
        this.load_servers();
        let weak = Rc::downgrade(&this);
        let watch: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(this) = weak.upgrade() {
                this.load_people();
            }
        });
        self.watch_keys(&watch);
        let kept = RefCell::new(Some((this, watch)));
        dialog.on_page_leave(move || {
            kept.take();
        });
        page
    }

    /// Bring in other people's keys from a file, once the user saw what it
    /// would do.
    fn import_keys(self: &Rc<Self>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let Some(path) =
                ask::open_file(&w.window, t("crypto.peers.importTitle"), "", &[]).await
            else {
                return;
            };
            let read = async {
                let data = ask::read_bytes(&path).await?;
                let data = base64::engine::general_purpose::STANDARD.encode(data);
                let params = json!({ "data_b64": data });
                let preview = w.core.call("pgp.peers.importPreview", params).await?;
                Ok::<_, String>((data, preview))
            };
            let (data, preview) = match read.await {
                Ok(read) => read,
                Err(err) => {
                    return w.say_in_front(&because(t("mobile.status.loadFailed"), &err));
                }
            };
            let ready = preview["ready"].as_array().cloned().unwrap_or_default();
            let updates = preview["updates"].as_array().map_or(0, Vec::len);
            let mut lines = preview_lines(&preview);
            if ready.is_empty() && updates == 0 {
                lines.insert(0, t("crypto.nothingNew").to_string());
                let ask = adw::AlertDialog::new(
                    Some(t("crypto.peers.importTitle")),
                    Some(&lines.join("\n")),
                );
                ask.add_response("close", t("buttons.close"));
                ask.present(Some(&w.front()));
                return;
            }
            let who: Vec<String> = ready.iter().take(8).map(owner).collect();
            if !who.is_empty() {
                lines.push(String::new());
                lines.extend(who);
                if ready.len() > 8 {
                    lines.push(tf("common.moreCount", &[("count", &(ready.len() - 8))]));
                }
            }
            lines.push(String::new());
            lines.push(t("crypto.peers.notVerifiedNote").to_string());
            let body = lines.join("\n");
            if !ask::confirm(
                &w.front(),
                t("crypto.peers.importTitle"),
                &body,
                t("common.import"),
                false,
            )
            .await
            {
                return;
            }
            let prints: Vec<&Value> = ready.iter().map(|key| &key["fingerprint"]).collect();
            let params = json!({ "data_b64": data, "fingerprints": prints });
            match w.core.call("pgp.peers.import", params).await {
                Ok(done) => {
                    w.keys_changed();
                    w.say_in_front(&match done["imported"].as_u64().unwrap_or(0) {
                        0 => t("crypto.keysUpdated").to_string(),
                        many => tf("crypto.peers.imported", &[("count", &many)]),
                    });
                }
                Err(err) => w.say_in_front(&because(t("feeds.toast.importFailed"), &err)),
            }
        });
    }
}

impl Page {
    fn load_people(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let peers = w.core.call("pgp.peers.list", json!({})).await;
            let Some(group) = this.people.upgrade() else {
                return;
            };
            let rows: Vec<(String, gtk::Widget)> = match peers {
                Ok(answer) => {
                    let peers = answer["peers"].as_array().cloned().unwrap_or_default();
                    group.set_description(peers.is_empty().then_some(t("crypto.peers.empty")));
                    peers.iter().map(|peer| this.person(peer)).collect()
                }
                Err(err) => {
                    let said = because(t("mobile.status.loadFailed"), &err);
                    group.set_description(Some(&glib::markup_escape_text(&said)));
                    Vec::new()
                }
            };
            let widgets = |rows: &[(String, gtk::Widget)]| -> Vec<gtk::Widget> {
                rows.iter().map(|(_, row)| row.clone()).collect()
            };
            swap_rows(&group, widgets(&this.people_rows.take()), &widgets(&rows));
            this.search.set_visible(rows.len() > 6);
            this.people_rows.replace(rows);
            this.filter();
        });
    }

    fn filter(&self) {
        let wanted = if self.search.is_visible() {
            self.search.text().trim().to_lowercase()
        } else {
            String::new()
        };
        for (text, row) in self.people_rows.borrow().iter() {
            row.set_visible(text.contains(&wanted));
        }
    }

    /// Someone's key, and what it is searched by.
    fn person(self: &Rc<Self>, peer: &Value) -> (String, gtk::Widget) {
        let (addr, key) = (str_of(peer, "addr"), &peer["info"]);
        let fingerprint = str_of(key, "fingerprint");
        let verified = peer["verified"] == true;
        let owner = owner(key);
        let name = owner.split('<').next().unwrap_or_default().trim();
        let name = if name.is_empty() { &addr } else { name }.to_string();
        let mut about = vec![
            if verified {
                t("crypto.peers.verified")
            } else {
                t("crypto.peers.known")
            }
            .to_string(),
            origin(peer["source"].as_str().unwrap_or_default()).to_string(),
        ];
        if peer["conflicts_with_verified"] == true {
            about.insert(0, t("crypto.peers.conflict").to_string());
        }
        if let Some(why) = unusable(key) {
            about.insert(0, why.to_string());
        }
        let title = if name == addr {
            addr.clone()
        } else {
            format!("{name} · {addr}")
        };
        let row = adw::ExpanderRow::builder()
            .title(&title)
            .subtitle(about.join(" · "))
            .use_markup(false)
            .title_lines(1)
            .build();
        if verified {
            row.add_prefix(
                &gtk::Image::builder()
                    .icon_name("security-high-symbolic")
                    .css_classes(["success"])
                    .build(),
            );
        }
        row.add_row(&print_row(t("crypto.fingerprint"), &fingerprint));
        let seen = peer["last_seen"].as_i64().unwrap_or(0);
        if seen > 0 {
            row.add_row(
                &adw::ActionRow::builder()
                    .title(tf(
                        "crypto.peers.lastSeen",
                        &[("date", &super::long_date(seen))],
                    ))
                    .build(),
            );
        }
        let check = adw::ButtonRow::builder()
            .title(if verified {
                t("crypto.peers.unverify")
            } else {
                t("crypto.verifyKey")
            })
            .build();
        let (w, who, print, called) = (
            self.w.clone(),
            addr.clone(),
            fingerprint.clone(),
            name.clone(),
        );
        check.connect_activated(move |_| {
            let Some(w) = w.upgrade() else { return };
            if !verified {
                return w.verify_key(&who, &called, &print, "");
            }
            let body = tf("crypto.peers.unverifyMessage", &[("sender", &called)]);
            let params = json!({
                "addr": who, "fingerprint": print, "confirm": "", "verified": false,
            });
            glib::spawn_future_local(async move {
                let title = t("crypto.peers.unverifyTitle");
                if ask::confirm(
                    &w.front(),
                    title,
                    &body,
                    t("sync.removeDevice.action"),
                    false,
                )
                .await
                {
                    if let Err(err) = w.core.call("pgp.peers.setVerified", params).await {
                        w.say_in_front(&plain(&err));
                    }
                    w.keys_changed();
                }
            });
        });
        row.add_row(&check);
        let remove = adw::ButtonRow::builder()
            .title(t("crypto.peers.remove"))
            .build();
        remove.add_css_class("destructive-action");
        let (w, who, called) = (self.w.clone(), addr.clone(), name.clone());
        remove.connect_activated(move |_| {
            let Some(w) = w.upgrade() else { return };
            let body = tf("crypto.peers.removeMessage", &[("sender", &called)]);
            let params = json!({ "addr": who, "fingerprint": fingerprint });
            glib::spawn_future_local(async move {
                if ask::confirm(
                    &w.front(),
                    t("crypto.peers.removeTitle"),
                    &body,
                    t("sync.removeDevice.action"),
                    true,
                )
                .await
                {
                    if let Err(err) = w.core.call("pgp.peers.remove", params).await {
                        w.say_in_front(&plain(&err));
                    }
                    w.keys_changed();
                }
            });
        });
        row.add_row(&remove);
        (format!("{owner} {addr}").to_lowercase(), row.upcast())
    }

    fn load_servers(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            match w.core.call("pgp.lookup.sources", json!({})).await {
                Ok(answer) => this.show_servers(&answer["sources"], &answer["defaults"]),
                Err(err) => w.say_in_front(&plain(&err)),
            }
        });
    }

    fn show_servers(self: &Rc<Self>, sources: &Value, defaults: &Value) {
        let Some(group) = self.servers.upgrade() else {
            return;
        };
        let sources = sources.as_array().cloned().unwrap_or_default();
        let is_default = |source: &Value| {
            let mut known = defaults.as_array().into_iter().flatten();
            known.any(|known| known["kind"] == source["kind"] && known["url"] == source["url"])
        };
        let mut rows: Vec<gtk::Widget> = Vec::new();
        for (at, source) in sources.iter().enumerate() {
            let row = adw::SwitchRow::builder()
                .title(source_name(source))
                .subtitle(match source["kind"].as_str() {
                    Some("wkd") => t("crypto.sources.kind.wkd"),
                    Some("vks") => t("crypto.sources.kind.vks"),
                    _ => t("crypto.sources.kind.hkp"),
                })
                .active(source["enabled"] == true)
                .build();
            let (this, all) = (Rc::downgrade(self), sources.clone());
            row.connect_active_notify(move |row| {
                if let Some(this) = this.upgrade() {
                    let mut all = all.clone();
                    all[at]["enabled"] = json!(row.is_active());
                    this.save_servers(all);
                }
            });
            if !is_default(source) {
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text(t("crypto.sources.remove"))
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let (this, mut all) = (Rc::downgrade(self), sources.clone());
                all.remove(at);
                remove.connect_clicked(move |_| {
                    if let Some(this) = this.upgrade() {
                        this.save_servers(all.clone());
                    }
                });
                row.add_suffix(&remove);
            }
            rows.push(row.upcast());
        }
        let add = adw::ButtonRow::builder()
            .title(t("crypto.sources.add"))
            .start_icon_name("list-add-symbolic")
            .build();
        let (this, all) = (Rc::downgrade(self), sources.clone());
        add.connect_activated(move |_| {
            let (Some(this), mut all) = (this.upgrade(), all.clone()) else {
                return;
            };
            glib::spawn_future_local(async move {
                let Some(w) = this.w.upgrade() else { return };
                let hint = t("crypto.sources.kind.hkp");
                let place = "keyserver.ubuntu.com";
                let given = ask::text(
                    &w.front(),
                    t("crypto.sources.add"),
                    hint,
                    place,
                    "",
                    t("common.add"),
                )
                .await;
                let Some(given) = given else { return };
                let Some(url) = server_url(&given) else {
                    return w.say_in_front(t("profiles.badAddress"));
                };
                all.push(json!({ "kind": "hkp", "url": url, "enabled": true }));
                this.save_servers(all);
            });
        });
        rows.push(add.upcast());
        if json!(sources) != *defaults {
            let reset = adw::ButtonRow::builder()
                .title(t("crypto.sources.reset"))
                .build();
            let (this, usual) = (Rc::downgrade(self), defaults.clone());
            reset.connect_activated(move |_| {
                if let Some(this) = this.upgrade() {
                    this.save_servers(usual.as_array().cloned().unwrap_or_default());
                }
            });
            rows.push(reset.upcast());
        }
        swap_rows(&group, self.server_rows.take(), &rows);
        self.server_rows.replace(rows);
    }

    fn save_servers(self: &Rc<Self>, sources: Vec<Value>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Some(w) = this.w.upgrade() else { return };
            let params = json!({ "sources": sources });
            if let Err(err) = w.core.call("pgp.lookup.setSources", params).await {
                w.say_in_front(&plain(&err));
            }
            // As the core holds them, taken or not.
            this.load_servers();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_import_says_what_it_would_do() {
        let preview = json!({
            "ready": [{}],
            "skipped": [{ "reason": "expired" }, { "reason": "no_email" }],
            "already_present": [{}, {}],
            "replaces_unverified": ["bob@example.org"],
            "conflicts_with_verified": [],
            "updates": [],
            "unreadable": 0,
        });
        assert_eq!(
            preview_lines(&preview),
            [
                "1 key ready to import",
                "2 keys already here",
                "1 expired key skipped",
                "1 unusable key skipped",
                "Replaces the key Meron had for: bob@example.org",
            ]
        );
    }

    #[test]
    fn a_preview_does_not_say_it_is_done() {
        let preview = json!({
            "updates": [{}, {}],
            "conflicts_with_verified": ["ann@example.org"],
        });
        assert_eq!(
            preview_lines(&preview),
            ["Apply updates: 2", "Not the verified key: ann@example.org",]
        );
    }

    #[test]
    fn a_keyserver_is_reached_over_https() {
        let url = Some("https://keys.example.org".to_string());
        for typed in [
            "keys.example.org",
            "hkps://keys.example.org/",
            "https://keys.example.org",
        ] {
            assert_eq!(server_url(typed), url);
        }
        assert_eq!(server_url(" "), None);
        assert_eq!(server_url("ftp://x"), None);
    }
}
