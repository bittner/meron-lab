//! What stands in the window's place while the app can't be used: another
//! Meron app has the accounts, a newer Meron used the store last, or the core
//! couldn't start or is gone.

use super::i18n::{t, tf};
use super::{APP_NAME, core::Core, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::path::Path;
use std::rc::Rc;

pub struct Startup {
    /// The app, or the page over it.
    pub screens: gtk::Stack,
    /// For what the page has to say, the app's own being hidden.
    pub notices: adw::ToastOverlay,
    page: adw::StatusPage,
    core: Rc<Core>,
}

/// A page with `choices` below what it says.
fn fill(page: &adw::StatusPage, icon: &str, title: &str, body: &str, choices: &[&gtk::Button]) {
    page.set_icon_name(Some(icon));
    page.set_title(title);
    // The description is markup, and errors can hold any text.
    page.set_description(Some(&glib::markup_escape_text(body)));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_halign(gtk::Align::Center);
    for choice in choices {
        row.append(*choice);
    }
    page.set_child(Some(&row));
}

pub fn button(label: &str, suggested: bool) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(label)
        .use_underline(true)
        .css_classes(["pill"])
        .build();
    if suggested {
        button.add_css_class("suggested-action");
    }
    button
}

/// Closes the window it is in.
fn closing(label: &str) -> gtk::Button {
    let button = button(label, false);
    button.connect_clicked(|button| {
        if let Some(window) = button.root().and_downcast::<gtk::Window>() {
            window.close();
        }
    });
    button
}

impl Startup {
    pub fn new(app: &impl IsA<gtk::Widget>, core: Rc<Core>) -> Rc<Startup> {
        let page = adw::StatusPage::new();
        // The window's own header bars are hidden with the app.
        let framed = adw::ToolbarView::new();
        framed.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        framed.set_content(Some(&page));
        let screens = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        screens.add_named(app, Some("app"));
        screens.add_named(&framed, Some("page"));
        let notices = adw::ToastOverlay::new();
        notices.set_child(Some(&screens));
        Rc::new(Startup {
            screens,
            notices,
            page,
            core,
        })
    }

    pub fn show_app(&self) {
        self.screens.set_visible_child_name("app");
    }

    pub fn show(&self, icon: &str, title: &str, body: &str, choices: &[&gtk::Button]) {
        fill(&self.page, icon, title, body, choices);
        self.screens.set_visible_child_name("page");
    }

    /// The core brings the store up to its version before it opens it.
    pub fn migrating(&self) {
        self.show("", APP_NAME, t("connectivity.upgradingStore"), &[]);
        self.page
            .set_paintable(Some(&adw::SpinnerPaintable::new(Some(&self.page))));
    }

    /// Another Meron app has the accounts open: the core waits for it to
    /// quit, and can ask it to, as it may be running with no window.
    pub fn in_use(self: &Rc<Self>, detail: &Value) {
        let app = str_of(detail, "app").trim().to_string();
        let (title, body, quit) = if app.is_empty() {
            (
                t("store.inUse.titleUnnamed").to_string(),
                t("store.inUse.messageUnnamed").to_string(),
                t("store.inUse.quitOtherUnnamed").to_string(),
            )
        } else {
            (
                tf("store.inUse.title", &[("app", &app)]),
                tf("store.inUse.message", &[("app", &app)]),
                tf("store.inUse.quitOther", &[("app", &app.replace('_', "__"))]),
            )
        };
        let quit = button(&quit, true);
        let this = Rc::downgrade(self);
        quit.connect_clicked(move |button| {
            let Some(this) = this.upgrade() else { return };
            // Stays off on success: the other app quits, and `ready` follows.
            button.set_sensitive(false);
            let button = button.clone();
            glib::spawn_future_local(async move {
                let asked = this.core.call("store.askOtherToQuit", json!({})).await;
                if asked.is_err() {
                    this.notices
                        .add_toast(adw::Toast::new(t("store.inUse.quitOtherFailed")));
                    button.set_sensitive(true);
                }
            });
        });
        let choices = [&closing(t("buttons.cancel")), &quit];
        self.show("window-new-symbolic", &title, &body, &choices);
    }

    /// A newer Meron used the store last: the core opens it only once the
    /// user chose to, with a copy made first or without.
    pub fn newer(self: &Rc<Self>, detail: &Value) {
        self.ask_newer(detail, None);
    }

    fn ask_newer(self: &Rc<Self>, detail: &Value, failed: Option<&str>) {
        let quit = closing(t("store.newer.quit"));
        let open = button(t("store.newer.openAnyway"), false);
        let backup = button(t("store.newer.backupAndOpen"), true);
        for (choice, copy) in [(&open, false), (&backup, true)] {
            let (this, detail) = (Rc::downgrade(self), detail.clone());
            let others = [quit.clone(), open.clone(), backup.clone()];
            choice.connect_clicked(move |_| {
                let Some(this) = this.upgrade() else { return };
                // Off for good on success: `ready`, or a new question, follows.
                for button in &others {
                    button.set_sensitive(false);
                }
                let detail = detail.clone();
                glib::spawn_future_local(async move {
                    let params = json!({ "backup": copy });
                    match this.core.call("store.openNewer", params).await {
                        Ok(done) => {
                            if let Some(saved) = backed_up(&done) {
                                let toast = adw::Toast::builder().use_markup(false).timeout(8);
                                this.notices.add_toast(toast.title(saved).build());
                            }
                        }
                        Err(err) => this.ask_newer(&detail, Some(&err)),
                    }
                });
            });
        }
        self.show(
            "dialog-warning-symbolic",
            t("store.newer.title"),
            &newer_text(detail, failed),
            &[&quit, &open, &backup],
        );
    }

    /// The core runs, but can't open the store.
    pub fn fatal(&self, detail: &Value) {
        self.show(
            "dialog-error-symbolic",
            t("store.keyLost.title"),
            &str_of(detail, "message"),
            &[&closing(t("store.newer.quit"))],
        );
    }

    /// The core is gone, and stays so unless started `again`. What is being
    /// written stays in reach, to be copied.
    pub fn stopped(self: &Rc<Self>, again: impl Fn() + 'static) {
        let retry = button(t("updates.retry"), true);
        retry.connect_clicked(move |_| again());
        let back = button(t("gnome.engine.showWindow"), false);
        let this = Rc::downgrade(self);
        back.connect_clicked(move |_| {
            if let Some(this) = this.upgrade() {
                this.show_app();
            }
        });
        self.show(
            "dialog-error-symbolic",
            t("gnome.engine.stopped"),
            t("gnome.engine.stoppedHint"),
            &[&closing(t("store.newer.quit")), &back, &retry],
        );
    }
}

fn newer_text(detail: &Value, failed: Option<&str>) -> String {
    let question = tf(
        "store.newer.message",
        &[
            ("found", &detail["found"]),
            ("supported", &detail["supported"]),
        ],
    );
    match failed {
        Some(err) => format!(
            "{question}\n\n{}",
            tf("store.newer.failed", &[("error", &err)])
        ),
        None => question,
    }
}

/// Where the copies went, when some were made.
fn backed_up(done: &Value) -> Option<String> {
    let copies = done["backups"].as_array()?;
    let copies: Vec<&str> = copies.iter().filter_map(Value::as_str).collect();
    (!copies.is_empty()).then(|| tf("store.newer.backedUp", &[("path", &copies.join("\n"))]))
}

/// The core can't be run at all: a window that says so, there being no other.
pub fn cannot_start(app: &adw::Application, core: &Path, err: &std::io::Error) {
    let page = adw::StatusPage::new();
    fill(
        &page,
        "dialog-error-symbolic",
        t("store.engineMissing.title"),
        &format!(
            "{}\n\n{}: {err}",
            t("store.engineMissing.message"),
            core.display()
        ),
        &[&closing(t("store.newer.quit"))],
    );
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    view.set_content(Some(&page));
    adw::ApplicationWindow::builder()
        .application(app)
        .title(APP_NAME)
        .default_width(560)
        .default_height(520)
        .content(&view)
        .build()
        .present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_store_is_told_with_its_versions() {
        let detail = json!({ "found": 40, "supported": 34 });
        let asked = newer_text(&detail, None);
        assert!(asked.contains("(schema 40; this version supports 34)"));
        assert!(newer_text(&detail, Some("disk full")).ends_with("mail data: disk full"));
    }

    #[test]
    fn backups_are_named_when_made() {
        assert_eq!(backed_up(&json!({ "backups": [] })), None);
        assert_eq!(backed_up(&json!({})), None);
        assert_eq!(
            backed_up(&json!({ "backups": ["/a.bak", "/b.bak"] })).as_deref(),
            Some("Backup saved to /a.bak\n/b.bak")
        );
    }
}
