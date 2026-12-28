//! Signing in to Meron servers, choosing which of them the app opens in place
//! of this computer's mail, and what follows from one being open: its events,
//! and being signed out by it.

use super::i18n::{because, plain, t, tf};
use super::server::{self, Server};
use super::server_profiles::{ServerProfile, ServerProfiles, SignedIn, in_the_clear, normalized};
use super::settings::SettingsDialog;
use super::startup::{self, Startup};
use super::{Window, ask, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// How often mail is checked for while the window is seen, as Meron's web
/// page does: the server need not watch a mailbox.
const CHECKED_EVERY: Duration = Duration::from_secs(60);

/// Whom a sign-in is as, and where.
fn whereabouts(profile: &ServerProfile) -> String {
    let at = profile.url.strip_prefix("https://").unwrap_or(&profile.url);
    let who = &profile.signed_in_as;
    if profile.token_key.is_empty() {
        format!("{} · {who} · {at}", t("profiles.signedOutLabel"))
    } else {
        format!("{who} · {at}")
    }
}

impl Window {
    fn server_profiles(&self) -> ServerProfiles {
        ServerProfiles::new(self.core.profile.folder())
    }

    /// The server that is open; none with this computer's mail.
    pub fn server(&self) -> Option<&Server> {
        self.core.server.as_ref()
    }

    /// What the mail and events kept with no other account's are called.
    pub fn kept_here(&self) -> &'static str {
        if self.server().is_some() {
            t("profiles.onServer")
        } else {
            t("accounts.local.subtitle")
        }
    }

    // feature: app.server
    pub fn servers_page(self: &Rc<Self>, dialog: &SettingsDialog) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::builder()
            .title(t("settings.account.serverTitle"))
            .name("servers")
            .icon_name("network-server-symbolic")
            .build();
        let shown: Rc<RefCell<Option<adw::PreferencesGroup>>> = Rc::default();
        let (w, weak, over) = (Rc::downgrade(self), page.downgrade(), dialog.downgrade());
        let fill: Rc<dyn Fn()> = Rc::new(move || {
            let (Some(w), Some(page), Some(dialog)) = (w.upgrade(), weak.upgrade(), over.upgrade())
            else {
                return;
            };
            if let Some(old) = shown.take() {
                page.remove(&old);
            }
            let group = w.servers_list(&dialog);
            page.add(&group);
            shown.replace(Some(group));
        });
        fill();
        self.servers_changed.replace(Some(fill));
        let w = Rc::downgrade(self);
        dialog.on_page_leave(move || {
            if let Some(w) = w.upgrade() {
                w.servers_changed.take();
            }
        });
        page
    }

    fn servers_list(self: &Rc<Self>, dialog: &SettingsDialog) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title(t("profiles.switch"))
            .description(t("profiles.intro"))
            .build();
        let open = self.server().map(|server| server.profile.id.clone());
        let check = |row: &adw::ActionRow, id: Option<&str>| {
            let mark = gtk::Image::builder()
                .icon_name("object-select-symbolic")
                .tooltip_text(t("profiles.open"))
                .visible(open.as_deref() == id)
                .build();
            row.add_suffix(&mark);
        };
        let here = adw::ActionRow::builder()
            .title(t("sync.thisDevice"))
            .subtitle(t("profiles.localHint"))
            .activatable(open.is_some())
            .build();
        check(&here, None);
        let w = Rc::downgrade(self);
        here.connect_activated(move |_| {
            if let Some(w) = w.upgrade() {
                w.offer_opening("", t("profiles.local"));
            }
        });
        group.add(&here);
        let servers = match self.server_profiles().list() {
            Ok(servers) => servers,
            Err(err) => {
                group.add(
                    &adw::ActionRow::builder()
                        .use_markup(false)
                        .title(err)
                        .build(),
                );
                return group;
            }
        };
        for profile in servers {
            let signed_out = profile.token_key.is_empty();
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(profile.title())
                .subtitle(whereabouts(&profile))
                .activatable(signed_out || open.as_ref() != Some(&profile.id))
                .build();
            check(&row, Some(&profile.id));
            let choice = |run: fn(&Rc<Window>, &SettingsDialog, &ServerProfile)| {
                let (w, dialog) = (Rc::downgrade(self), dialog.downgrade());
                let profile = profile.clone();
                Rc::new(move || {
                    if let (Some(w), Some(dialog)) = (w.upgrade(), dialog.upgrade()) {
                        run(&w, &dialog, &profile);
                    }
                }) as Rc<dyn Fn()>
            };
            row.add_suffix(&ask::menu(
                "view-more-symbolic",
                t("common.more"),
                vec![
                    (
                        "document-edit-symbolic",
                        t("folders.rename.confirmButton"),
                        choice(|w, dialog, of| w.rename_server(dialog, of)),
                    ),
                    (
                        "dialog-password-symbolic",
                        t("chats.signInAgain"),
                        choice(|w, dialog, of| w.sign_in_to_server(dialog.as_dialog(), Some(of))),
                    ),
                    (
                        "application-exit-symbolic",
                        t("profiles.signOut"),
                        choice(|w, dialog, of| w.remove_server(dialog, of)),
                    ),
                ],
            ));
            let (w, over) = (Rc::downgrade(self), dialog.downgrade());
            row.connect_activated(move |_| {
                let (Some(w), Some(dialog)) = (w.upgrade(), over.upgrade()) else {
                    return;
                };
                if signed_out {
                    w.sign_in_to_server(dialog.as_dialog(), Some(&profile));
                } else {
                    w.offer_opening(&profile.id, &profile.title());
                }
            });
            group.add(&row);
        }
        let add = adw::ButtonRow::builder()
            .title(t("profiles.addServer"))
            .start_icon_name("list-add-symbolic")
            .build();
        let (w, dialog) = (Rc::downgrade(self), dialog.downgrade());
        add.connect_activated(move |_| {
            if let (Some(w), Some(dialog)) = (w.upgrade(), dialog.upgrade()) {
                w.sign_in_to_server(dialog.as_dialog(), None);
            }
        });
        group.add(&add);
        group
    }

    fn tell_servers_changed(&self) {
        let changed = self.servers_changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    fn offer_opening(self: &Rc<Self>, id: &str, name: &str) {
        let (w, id, title) = (self.clone(), id.to_string(), name.to_string());
        glib::spawn_future_local(async move {
            let body = t("gnome.server.openHint");
            if ask::confirm(&w.front(), &title, body, t("profiles.open"), false).await {
                w.open_server(&id);
            }
        });
    }

    /// Start again with the server `id`; empty for this computer's mail.
    fn open_server(self: &Rc<Self>, id: &str) {
        self.updates.start_again(Some(id));
        self.quit();
    }

    /// The app is going, to start again with another server.
    pub fn choose_server(&self, id: &str) {
        if let Err(err) = self.server_profiles().set_active(id) {
            eprintln!("meron-gnome: {err}");
        }
    }

    fn rename_server(self: &Rc<Self>, dialog: &SettingsDialog, profile: &ServerProfile) {
        let (w, dialog, profile) = (self.clone(), dialog.clone(), profile.clone());
        glib::spawn_future_local(async move {
            let old = profile.title();
            let name = ask::text(
                dialog.as_dialog(),
                t("folders.rename.confirmButton"),
                "",
                t("contacts.editorName"),
                &old,
                t("folders.rename.confirmButton"),
            )
            .await;
            let Some(name) = name else { return };
            if let Err(err) = w.server_profiles().rename(&profile.id, &name) {
                w.say_in_front(&plain(&err));
            }
            w.tell_servers_changed();
        });
    }

    fn remove_server(self: &Rc<Self>, dialog: &SettingsDialog, profile: &ServerProfile) {
        let (w, dialog, profile) = (self.clone(), dialog.clone(), profile.clone());
        glib::spawn_future_local(async move {
            let title = t("settings.signOut.title");
            let body = tf("profiles.signOutConfirm", &[("server", &profile.title())]);
            let is_open = w.server().is_some_and(|open| open.profile.id == profile.id);
            if !ask::confirm(
                dialog.as_dialog(),
                title,
                &body,
                t("settings.signOut.title"),
                true,
            )
            .await
            {
                return;
            }
            if is_open {
                // What is being written has to reach the server before.
                w.updates.sign_out_after(profile);
                w.quit();
                return;
            }
            if let Err(err) = w.drop_server(&profile).await {
                w.say_in_front(&plain(&err));
            }
            w.tell_servers_changed();
        });
    }

    /// Take a server from the list, its sign-in with it.
    pub async fn drop_server(&self, profile: &ServerProfile) -> Result<(), String> {
        self.server_profiles().remove(&profile.id)?;
        server::forget_info(self.core.profile.folder(), &profile.id);
        self.end_sign_in(profile).await;
        Ok(())
    }

    /// Give up the sign-in `profile` tells of, here and on its server.
    async fn end_sign_in(&self, profile: &ServerProfile) {
        if profile.token_key.is_empty() {
            return;
        }
        let of = json!({ "profile": profile.token_key });
        let read = self.core.call_here("server.tokenGet", of.clone()).await;
        let token = str_of(&read.unwrap_or_default(), "token");
        if let Err(err) = self.core.call_here("server.tokenDelete", of).await {
            eprintln!("meron-gnome: the server's token stays in the keyring: {err}");
        }
        self.core.profile.forget_server_files(&profile.token_key);
        if !token.is_empty() {
            server::sign_out(&profile.url, &token).await;
        }
    }

    /// Ask where the server is and who signs in, or sign in to `known` again.
    fn sign_in_to_server(
        self: &Rc<Self>,
        over: &impl IsA<gtk::Widget>,
        known: Option<&ServerProfile>,
    ) {
        let address = adw::EntryRow::builder()
            .title(t("profiles.serverAddress"))
            .input_purpose(gtk::InputPurpose::Url)
            .build();
        let name = adw::EntryRow::builder()
            .title(t("profiles.userName"))
            .build();
        let password = adw::PasswordEntryRow::builder()
            .title(t("accounts.fields.password"))
            .build();
        let who = adw::PreferencesGroup::builder().description("").build();
        for row in [
            address.upcast_ref::<gtk::Widget>(),
            name.upcast_ref(),
            password.upcast_ref(),
        ] {
            who.add(row);
        }
        if let Some(known) = known {
            address.set_text(&known.url);
            name.set_text(&known.signed_in_as);
        }
        let w = self.clone();
        let (at, user, secret) = (address.clone(), name.clone(), password.clone());
        let (form, done) = crate::feeds::form(
            t("profiles.addServer"),
            t("sync.account.signIn"),
            &[&who],
            move || {
                let w = w.clone();
                let (at, user, secret) = (at.text(), user.text(), secret.text());
                async move { w.sign_in_at(&at, user.trim(), &secret).await }
            },
        );
        let ready = {
            let done = done.downgrade();
            let rows = (address.clone(), name.clone(), password.clone());
            move || {
                let filled = !rows.0.text().trim().is_empty()
                    && !rows.1.text().trim().is_empty()
                    && !rows.2.text().is_empty();
                if let Some(done) = done.upgrade() {
                    done.set_sensitive(filled);
                }
            }
        };
        ready();
        for entry in [
            address.upcast_ref::<gtk::Editable>(),
            name.upcast_ref(),
            password.upcast_ref(),
        ] {
            let ready = ready.clone();
            entry.connect_changed(move |_| ready());
        }
        form.present(Some(over));
        if known.is_some() {
            password.grab_focus();
        } else {
            address.grab_focus();
        }
    }

    async fn sign_in_at(
        self: &Rc<Self>,
        address: &str,
        name: &str,
        password: &str,
    ) -> Result<(), String> {
        let url = normalized(address)?;
        if in_the_clear(&url) {
            let body = t("profiles.plainHttp");
            let title = t("sync.account.signIn");
            if !ask::confirm(&self.front(), title, body, t("sync.account.signIn"), true).await {
                return Err(String::new());
            }
        }
        let (info, said) = server::look_at(&url).await?;
        let (token, signed_in_as) = server::sign_in(&url, name, password).await?;
        let sign_in = SignedIn {
            url: url.clone(),
            signed_in_as: if signed_in_as.is_empty() {
                name.to_string()
            } else {
                signed_in_as
            },
            name: String::new(),
            server_name: info.name,
        };
        let profiles = self.server_profiles();
        // The keyring first: a listed server has its token there.
        let kept = async {
            let profile = profiles.prepare(&sign_in)?;
            let params = json!({ "profile": profile.token_key, "token": token });
            self.core.call_here("server.tokenSet", params).await?;
            match profiles.keep(&profile) {
                Ok(replaced) => Ok((profile, replaced)),
                Err(err) => {
                    let params = json!({ "profile": profile.token_key });
                    let _ = self.core.call_here("server.tokenDelete", params).await;
                    Err(err)
                }
            }
        };
        let (profile, replaced) = match kept.await {
            Ok(kept) => kept,
            Err(err) => {
                server::sign_out(&url, &token).await;
                return Err(because(t("mobile.android.fileSaveFailed"), &err));
            }
        };
        server::keep_info(self.core.profile.folder(), &profile.id, &said);
        self.tell_servers_changed();
        let is_open = self
            .server()
            .is_some_and(|open| open.profile.id == profile.id);
        if let Some(server) = self.server().filter(|_| is_open) {
            if server.is_closed() {
                server.renew(&token);
            }
            match replaced {
                // The app goes by the sign-in this one replaces, which ends
                // once what is being written is saved with it.
                Some(replaced) if replaced.token_key == server.profile.token_key => {
                    self.updates.end_after(replaced);
                }
                Some(replaced) => self.end_sign_in(&replaced).await,
                None => {}
            }
            self.open_server(&profile.id);
            return Ok(());
        }
        if let Some(replaced) = replaced {
            self.end_sign_in(&replaced).await;
        }
        self.offer_opening(&profile.id, &profile.title());
        Ok(())
    }

    /// What is left to do for servers as the app goes.
    pub async fn finish_servers(&self) {
        if let Some((profile, remove)) = self.updates.ending() {
            let ended = if remove {
                self.drop_server(&profile).await
            } else {
                self.end_sign_in(&profile).await;
                Ok(())
            };
            if let Err(err) = ended {
                eprintln!("meron-gnome: {err}");
            }
        }
    }

    /// The server refused this device's sign-in, or it is gone from the
    /// keyring: there is nothing to show until the user signs in again.
    pub fn server_closed(self: &Rc<Self>, startup: &Rc<Startup>, detail: &Value) {
        let Some(server) = self.server() else { return };
        // The app ended it itself, as it goes.
        if self.leaving.get() {
            return;
        }
        let profile = server.profile.clone();
        let profiles = self.server_profiles();
        if let Err(err) = profiles.signed_out(&profile.id, &profile.token_key) {
            eprintln!("meron-gnome: {err}");
        }
        self.blocked.set(true);
        let core = self.core.clone();
        let of = json!({ "profile": profile.token_key });
        glib::spawn_future_local(async move {
            let _ = core.call_here("server.tokenDelete", of).await;
            core.profile.forget_server_files(&profile.token_key);
        });
        let profile = server.profile.clone();
        let title = tf("profiles.signedOut", &[("server", &profile.title())]);
        let body = if detail["reason"] == "no_token" {
            t("profiles.passwordAgain")
        } else {
            t("gnome.server.signedOut")
        };
        let here = startup::button(t("profiles.local"), false);
        let w = Rc::downgrade(self);
        here.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.open_server("");
            }
        });
        let again = startup::button(t("chats.signInAgain"), true);
        let w = Rc::downgrade(self);
        again.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.sign_in_to_server(&w.window, Some(&profile));
            }
        });
        startup.show("network-server-symbolic", &title, body, &[&here, &again]);
        self.window.present();
    }

    /// Take in what a server announces beside what the core does.
    pub fn server_event(self: &Rc<Self>, event: &str, detail: &Value) {
        let Some(server) = self.server() else { return };
        match event {
            // The server watches the user's own mailbox, and leaves reading
            // it to whoever shows it.
            "gateway.mailChanged" => self.check_mail(vec![str_of(detail, "account_id")]),
            "gateway.accountChanged" => self.clone().load_accounts(),
            // Changed on another of the user's devices.
            "gateway.prefsChanged" if detail["session"] != server.session.as_str() => {
                self.reread_accounts();
            }
            // Drawn with them.
            server::PICTURED => {
                self.reread_accounts();
                if self.on_board() {
                    self.show_board_look();
                }
                for pane in self.chats.open_panes() {
                    pane.show_background(self);
                }
            }
            "reminder.due" => self.remind(detail),
            // What came while the stream was down is only known by looking.
            server::OPENED => {
                self.clone().load_accounts();
                self.load_chats();
                self.tasks_changed();
                self.calendar_changed();
                self.contacts_changed();
            }
            _ => {}
        }
    }

    fn reread_accounts(self: &Rc<Self>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            w.read_accounts().await;
            w.load_badges();
        });
    }

    /// Have the server look for mail in `accounts`; what there is comes as an
    /// event.
    fn check_mail(self: &Rc<Self>, accounts: Vec<String>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            for id in accounts.iter().filter(|id| !id.is_empty()) {
                let params = json!({ "account_id": id });
                if let Err(err) = w.core.call("mail.sync", params).await {
                    eprintln!("meron-gnome: mail.sync: {err}");
                }
            }
        });
    }

    /// Follow the open server, if there is one.
    pub fn follow_server(self: &Rc<Self>) {
        if self.server().is_none() {
            return;
        }
        server::follow(&self.core);
        let w = Rc::downgrade(self);
        glib::timeout_add_local(CHECKED_EVERY, move || {
            let Some(w) = w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if w.window.is_visible() && !w.window.is_suspended() && !w.blocked.get() {
                let accounts = w.accounts.borrow();
                w.check_mail(accounts.iter().map(|one| str_of(one, "id")).collect());
            }
            glib::ControlFlow::Continue
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_says_who_is_signed_in_where() {
        let mut profile = ServerProfile {
            id: "server-1".into(),
            url: "https://mail.example.com".into(),
            signed_in_as: "ann".into(),
            name: String::new(),
            server_name: String::new(),
            token_key: "server-1-a".into(),
        };
        assert_eq!(whereabouts(&profile), "ann · mail.example.com");
        profile.token_key.clear();
        assert_eq!(whereabouts(&profile), "Signed out · ann · mail.example.com");
    }
}
