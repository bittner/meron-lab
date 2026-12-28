//! A web page in a column of the board: where it may go, the windows it may
//! open, and the cookies and storage it keeps.

use super::here::WEB_NOTIFIERS;
use super::i18n::{because, t};
use super::{ICON_NAME, Window, ask, notifies_by_freedesktop, open_uri, str_of};
use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::path::Path;
use std::rc::Rc;
use webkit::prelude::*;

/// The action a page's notification opens its column with.
pub const SHOW_WEB_COLUMN: &str = "show-web-column";

/// On every web view of a column, whose page has the keys pressed in it.
const PAGE: &str = "web-page";

/// Hosts that only pass a link on, with the address it is really to.
const PASSING_ON: [&str; 3] = ["l.instagram.com", "l.facebook.com", "l.threads.com"];

/// The host of a web address.
pub fn host(url: &str) -> Option<String> {
    let url = glib::Uri::parse(url, glib::UriFlags::NONE).ok()?;
    let web = matches!(url.scheme().as_str(), "http" | "https");
    let host = url.host().filter(|host| web && !host.is_empty())?;
    Some(host.to_lowercase())
}

/// The site an address is of: `x.com` for `https://api.x.com/1`.
pub fn site(url: &str) -> Option<String> {
    let host = host(url)?;
    if glib::hostname_is_ip_address(&host) {
        return Some(host);
    }
    // One label more than a suffix anyone can register under. soup's
    // tld_get_base_domain says so itself, but its binding reads freed memory.
    let mut site = host.as_str();
    while let Some((_, parent)) = site.split_once('.') {
        if soup::tld_domain_is_public_suffix(parent) {
            break;
        }
        site = parent;
    }
    // Not under any known suffix, such as a machine of the local network.
    Some(if site.contains('.') { site } else { &host }.to_string())
}

/// Where a link leads, past the page some sites put before it.
fn led_to(url: &str) -> String {
    if !host(url).is_some_and(|host| PASSING_ON.contains(&host.as_str())) {
        return url.to_string();
    }
    let query = glib::Uri::parse(url, glib::UriFlags::ENCODED_QUERY)
        .ok()
        .and_then(|url| url.query());
    query
        .and_then(|query| {
            let to = query.split('&').find_map(|part| part.strip_prefix("u="))?;
            glib::Uri::unescape_string(to, None).map(|to| to.to_string())
        })
        .filter(|to| host(to).is_some())
        .unwrap_or_else(|| url.to_string())
}

#[derive(Debug, PartialEq)]
enum Goes {
    /// On in the page.
    Here,
    Outside(String),
    Nowhere,
}

/// Where a page may go: anywhere on the web by itself, as signing in does,
/// but a link clicked to another site opens in the browser. `at` is the page
/// it is on and `home` the column's own.
fn goes(url: &str, clicked: bool, gesture: bool, at: &str, home: &str) -> Goes {
    let scheme = url.split(':').next().unwrap_or_default().to_lowercase();
    match scheme.as_str() {
        "http" | "https" => {
            let to = led_to(url);
            let there = site(&to);
            if !clicked || there == site(at) || there == site(home) {
                Goes::Here
            } else {
                Goes::Outside(to)
            }
        }
        "about" | "blob" | "data" | "javascript" => Goes::Here,
        "mailto" | "tel" if gesture => Goes::Outside(url.to_string()),
        // Any other would start an app with what the page chose.
        _ => Goes::Nowhere,
    }
}

/// Whether `focus` is a column's page, which takes the keys pressed.
pub fn is_page(focus: &gtk::Widget) -> bool {
    focus.has_css_class(PAGE)
}

/// Has a page think it is on screen, before any of its own scripts run.
const ALWAYS_SEEN: &str = "
for (const [name, value] of [['hidden', false], ['visibilityState', 'visible']])
    Object.defineProperty(Document.prototype, name, { get: () => value, configurable: true });
window.addEventListener('visibilitychange', event => event.stopImmediatePropagation(), true);
";

/// Never tell `web` that it is out of sight: a site such as X loads its
/// timeline anew once seen again, and the place in it is lost. Another board
/// or window in front is enough for that.
pub fn seem_seen(web: &webkit::WebView) {
    if let Some(scripts) = web.user_content_manager() {
        scripts.add_script(&webkit::UserScript::new(
            ALWAYS_SEEN,
            webkit::UserContentInjectedFrames::AllFrames,
            webkit::UserScriptInjectionTime::Start,
            &[],
            &[],
        ));
    }
}

/// What a page for phones is asked for as: Safari, whose engine this is too.
const PHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) \
    AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1";

/// Have sites send `web` their pages for phones.
pub fn as_on_phone(web: &webkit::WebView) {
    if let Some(settings) = WebViewExt::settings(web) {
        settings.set_user_agent(Some(PHONE));
    }
}

/// Keep the page to what a column is for. `home` is the column's address.
pub fn guard(web: &webkit::WebView, home: &str) {
    web.add_css_class(PAGE);
    // Cameras and microphones are refused below, but a page asking which there
    // are is enough for WebKit to ask the desktop, and to spin until it
    // answers.
    if let Some(settings) = WebViewExt::settings(web) {
        settings.set_enable_media_stream(false);
    }
    let own = home.to_string();
    web.connect_decide_policy(move |web, decision, kind| {
        use webkit::PolicyDecisionType::{NavigationAction, NewWindowAction, Response};
        // WebKit would drop a file it can't show, unless it is sent as an
        // attachment.
        if kind == Response && is_file(decision) {
            decision.download();
            return true;
        }
        if kind != NavigationAction && kind != NewWindowAction {
            return false;
        }
        let action = decision
            .downcast_ref::<webkit::NavigationPolicyDecision>()
            .and_then(|navigation| navigation.navigation_action());
        let Some(action) = action else {
            return false;
        };
        let Some(url) = action.request().and_then(|request| request.uri()) else {
            return false;
        };
        let clicked = action.navigation_type() == webkit::NavigationType::LinkClicked;
        let at = web.uri().unwrap_or_default();
        let gesture = action.is_user_gesture();
        match goes(&url, clicked, gesture, &at, &own) {
            // A link of the site to a new tab; what a script opens gets its
            // window (see `popup`).
            Goes::Here if kind == NewWindowAction && clicked => web.load_uri(&url),
            Goes::Here => return false,
            // A script clicked it, maybe an ad's: that starts no browser, and
            // opens no window.
            Goes::Outside(_) if !gesture => {
                if kind == NavigationAction {
                    return false;
                }
            }
            Goes::Outside(url) => {
                if let Some(window) = web.root().and_downcast::<gtk::Window>() {
                    open_uri(&window, &url);
                }
            }
            Goes::Nowhere => {}
        }
        decision.ignore();
        true
    });
    let own = home.to_string();
    web.connect_create(move |web, _| popup(web, &own).map(|page| page.upcast()));
    // Notifying is allowed before this (see `pass_on_notices`).
    web.connect_permission_request(|_, request| {
        request.deny();
        true
    });
}

/// Whether what a page goes to is a file to save, as WebKit can't show it.
fn is_file(decision: &webkit::PolicyDecision) -> bool {
    let Some(decision) = decision.downcast_ref::<webkit::ResponsePolicyDecision>() else {
        return false;
    };
    // An answer without content leaves the page as it is.
    let empty = decision
        .response()
        .is_some_and(|response| matches!(response.status_code(), 204 | 205));
    decision.is_main_frame_main_resource() && !decision.is_mime_type_supported() && !empty
}

/// A window a page opened, such as to sign in with another site: with the
/// cookies of the page, which it can answer to.
/// Never as on a phone, even from a page that is: passing for another browser
/// may have a sign-in refused.
fn popup(web: &webkit::WebView, home: &str) -> Option<webkit::WebView> {
    let over = web.root().and_downcast::<gtk::Window>()?;
    let page = webkit::WebView::builder().related_view(web).build();
    guard(&page, home);
    let header = adw::HeaderBar::new();
    let content = adw::ToolbarView::new();
    content.add_top_bar(&header);
    content.set_content(Some(&page));
    let window = adw::Window::builder()
        .transient_for(&over)
        .default_width(520)
        .default_height(680)
        .content(&content)
        .build();
    // Whose page it is, as a password may be asked for.
    let titled = window.downgrade();
    page.connect_uri_notify(move |page| {
        if let Some(window) = titled.upgrade() {
            let host = page.uri().and_then(|url| host(&url));
            window.set_title(host.as_deref());
        }
    });
    let shown = window.downgrade();
    page.connect_ready_to_show(move |_| {
        if let Some(window) = shown.upgrade() {
            window.present();
        }
    });
    let closed = window.downgrade();
    page.connect_close(move |_| {
        if let Some(window) = closed.upgrade() {
            window.close();
        }
    });
    // It runs in the process of the page that opened it, and goes with it.
    let ended = window.downgrade();
    page.connect_web_process_terminated(move |_, _| {
        if let Some(window) = ended.upgrade() {
            window.close();
        }
    });
    Some(page)
}

/// The address of a proxy as Meron's settings have it, or None for none.
fn proxy_address(proxy: &Value) -> Option<String> {
    let scheme = match proxy["mode"].as_str()? {
        "http" => "http",
        "socks5" => "socks5",
        _ => return None,
    };
    let host = str_of(proxy, "host");
    let port = proxy["port"].as_u64().unwrap_or_default();
    if host.is_empty() || port == 0 {
        return None;
    }
    let host = match host.contains(':') && !host.starts_with('[') {
        true => format!("[{host}]"),
        false => host,
    };
    let escaped = |key: &str| glib::Uri::escape_string(&str_of(proxy, key), None, false);
    let user = match escaped("username") {
        user if user.is_empty() => String::new(),
        user => format!("{user}:{}@", escaped("password")),
    };
    Some(format!("{scheme}://{user}{host}:{port}"))
}

/// Connect through `proxy`, or without one as this computer does, unless an
/// account is set to connect directly.
pub fn follow_proxy(session: &webkit::NetworkSession, proxy: &Value) {
    match proxy_address(proxy) {
        Some(address) => session.set_proxy_settings(
            webkit::NetworkProxyMode::Custom,
            Some(&webkit::NetworkProxySettings::new(Some(&address), &[])),
        ),
        None if proxy["mode"] == "direct" => {
            session.set_proxy_settings(webkit::NetworkProxyMode::NoProxy, None);
        }
        None => session.set_proxy_settings(webkit::NetworkProxyMode::Default, None),
    }
}

/// The proxy the mail of `account` goes through: its own where it has one,
/// else the app's.
fn proxy_of<'a>(account: &'a Value, app: &'a Value) -> &'a Value {
    match account["proxy"]["mode"].as_str() {
        None | Some("" | "global") => app,
        Some(_) => &account["proxy"],
    }
}

/// Clear all that a profile keeps.
pub async fn clear(kept: &webkit::WebsiteDataManager) -> Result<(), String> {
    let (done, cleared) = async_channel::bounded(1);
    kept.clear(
        webkit::WebsiteDataTypes::all(),
        glib::TimeSpan::from_seconds(0),
        None::<&gio::Cancellable>,
        move |result| {
            let _ = done.try_send(result.map_err(|err| err.to_string()));
        },
    );
    cleared.recv().await.unwrap_or(Ok(()))
}

/// The origin of a web address, as "https://x.com" or with its port.
pub fn origin(url: &str) -> Option<String> {
    let host = host(url)?;
    let url = glib::Uri::parse(url, glib::UriFlags::NONE).ok()?;
    let port = match url.port() {
        port if port > 0 => format!(":{port}"),
        _ => String::new(),
    };
    Some(format!("{}://{host}{port}", url.scheme()))
}

/// The origins kept, and whether each may notify.
fn read_notifiers(kept: &Value) -> Vec<(String, bool)> {
    let kept = kept.as_array().into_iter().flatten();
    kept.filter_map(|one| Some((origin(one["origin"].as_str()?)?, one["allowed"] == true)))
        .collect()
}

/// What a notification opens: its column, and its ID among those shown.
fn read_target(target: &str) -> Option<(String, String)> {
    let target: Value = serde_json::from_str(target).ok()?;
    let part = |at: usize| target[at].as_str().map(str::to_string);
    Some((part(0)?, part(1)?))
}

impl Window {
    /// The origins that asked to notify, and whether each may.
    pub(super) fn web_notifiers(&self) -> Vec<(String, bool)> {
        read_notifiers(&self.here.get(WEB_NOTIFIERS))
    }

    /// Whether `origin` may notify; None when it never asked.
    fn may_notify(&self, origin: &str) -> Option<bool> {
        let known = self.web_notifiers();
        let known = known.into_iter().find(|(known, _)| known == origin);
        known.map(|(_, may)| may)
    }

    pub(super) fn let_notify(&self, origin: &str, may: bool) {
        let mut known = self.web_notifiers();
        match known.iter_mut().find(|(known, _)| known == origin) {
            Some(one) => one.1 = may,
            None => known.push((origin.to_string(), may)),
        }
        let known: Vec<Value> = known
            .iter()
            .map(|(origin, may)| json!({ "origin": origin, "allowed": may }))
            .collect();
        if let Err(err) = self.here.set(WEB_NOTIFIERS, json!(known)) {
            eprintln!("meron-gnome: cannot save who may notify: {err}");
        }
    }

    /// Tell WebKit who may notify, as it starts a page's process: a page can
    /// only ask once it was clicked in.
    pub(super) fn tell_web_notifiers(self: &Rc<Self>) {
        let Some(context) = webkit::WebContext::default() else {
            return;
        };
        let w = Rc::downgrade(self);
        context.connect_initialize_notification_permissions(move |context| {
            let Some(w) = w.upgrade() else { return };
            let known = w.web_notifiers();
            let those = |may: bool| -> Vec<_> {
                let known = known.iter().filter(|(_, one)| *one == may);
                known
                    .map(|(origin, _)| webkit::SecurityOrigin::for_uri(origin))
                    .collect()
            };
            let (allowed, refused) = (those(true), those(false));
            context.initialize_notification_permissions(
                &allowed.iter().collect::<Vec<_>>(),
                &refused.iter().collect::<Vec<_>>(),
            );
        });
    }

    /// Let a column's page notify, and show what it does as the app's own, to open that
    /// column when clicked.
    pub(super) fn pass_on_notices(self: &Rc<Self>, page: &webkit::WebView, column: &str) {
        let w = Rc::downgrade(self);
        page.connect_permission_request(move |page, request| {
            if !request.is::<webkit::NotificationPermissionRequest>() {
                return false;
            }
            let from = page.uri().and_then(|url| origin(&url));
            let (Some(w), Some(from)) = (w.upgrade(), from) else {
                return false;
            };
            match w.may_notify(&from) {
                Some(false) => request.deny(),
                known => {
                    request.allow();
                    if known.is_none() {
                        w.let_notify(&from, true);
                    }
                }
            }
            true
        });
        let (w, column) = (Rc::downgrade(self), column.to_string());
        page.connect_show_notification(move |page, notice| {
            let Some(w) = w.upgrade() else { return false };
            // Turned off since the page was loaded.
            let from = page.uri().and_then(|url| origin(&url));
            if from.and_then(|from| w.may_notify(&from)) == Some(false) {
                return true;
            }
            let (Some(app), Some(shown)) = (w.window.application(), w.web_column(&column)) else {
                return false;
            };
            // GLib takes no NUL inside a string, and a page may send one.
            let text = |text: Option<glib::GString>| text.unwrap_or_default().replace('\0', "");
            // One of the same tag takes the place of the last.
            let tag = match text(notice.tag()) {
                tag if tag.is_empty() => notice.id().to_string(),
                tag => format!("tag-{tag}"),
            };
            let id = format!("web-{column}-{tag}");
            // Whose it is comes last, as the page writes the rest.
            let body = format!("{}\n{}", text(notice.body()), shown.spec.title());
            let body = match notifies_by_freedesktop() {
                // The freedesktop service may read the body as markup.
                true => glib::markup_escape_text(body.trim()).to_string(),
                false => body.trim().to_string(),
            };
            let says = gio::Notification::new(&text(notice.title()));
            says.set_body(Some(&body));
            says.set_icon(&gio::ThemedIcon::new(ICON_NAME));
            let target = json!([column, id]).to_string().to_variant();
            says.set_default_action_and_target_value(
                &format!("app.{SHOW_WEB_COLUMN}"),
                Some(&target),
            );
            app.send_notification(Some(&id), &says);
            let (weak, gone) = (Rc::downgrade(&w), id.clone());
            notice.connect_closed(move |closed| {
                let Some(w) = weak.upgrade() else { return };
                let mut notices = w.board.web.notices.borrow_mut();
                // Unless another took its place.
                if notices.get(&gone) == Some(closed) {
                    notices.remove(&gone);
                    if let Some(app) = w.window.application() {
                        app.withdraw_notification(&gone);
                    }
                }
            });
            w.board.web.notices.borrow_mut().insert(id, notice.clone());
            true
        });
    }

    /// Open the column a notification is of, and tell its page.
    pub fn show_notified_page(self: &Rc<Self>, target: &str) {
        self.window.present();
        let Some((column, id)) = read_target(target) else {
            return;
        };
        self.show_web_column(&column);
        let notice = self.board.web.notices.borrow_mut().remove(&id);
        if let Some(notice) = notice {
            notice.clicked();
        }
    }

    /// The app's proxy, as set in Meron: this computer's, whatever is open,
    /// as the pages are loaded from here.
    pub(super) async fn app_proxy(&self) -> Result<Value, String> {
        let wanted = json!({ "keys": ["proxy"] });
        let prefs = self.core.call_here("app.prefsGet", wanted).await?;
        Ok(prefs["prefs"]["proxy"].clone())
    }

    /// What the pages of `account`'s mail and feeds load through. It goes the
    /// way their mail does, and keeps nothing: neither cookies nor pictures
    /// outlast the app.
    pub(super) fn mail_session(&self, account: &str) -> webkit::NetworkSession {
        // A server's accounts connect from there; what is loaded here goes
        // the app's own way.
        let of = if self.server().is_none() { account } else { "" };
        let mut sessions = self.mail_sessions.borrow_mut();
        let session = sessions.entry(of.to_string()).or_insert_with(|| {
            let session = webkit::NetworkSession::new_ephemeral();
            self.mail_follows_proxy(&session, of);
            session
        });
        session.clone()
    }

    fn mail_follows_proxy(&self, session: &webkit::NetworkSession, account: &str) {
        let account = self.account(account).unwrap_or_default();
        let app = self.mail_proxy.borrow();
        // Not known: nowhere, rather than around one that is set.
        let nowhere = json!({ "mode": "http", "host": "127.0.0.1", "port": 9 });
        follow_proxy(
            session,
            proxy_of(&account, app.as_ref().unwrap_or(&nowhere)),
        );
    }

    /// The app's proxy or an account's may have changed: mail open already
    /// goes that way too, as its remote pictures may be asked for yet.
    pub(super) fn mail_proxies_changed(&self) {
        for (account, session) in self.mail_sessions.borrow().iter() {
            // One whose account is gone keeps its way.
            if account.is_empty() || self.account(account).is_some() {
                self.mail_follows_proxy(session, account);
            }
        }
    }

    /// What keeps cookies and storage in `folder`, which only the user may
    /// read.
    pub(super) fn web_session(
        self: &Rc<Self>,
        folder: &Path,
    ) -> std::io::Result<webkit::NetworkSession> {
        use std::os::unix::fs::DirBuilderExt;
        let (data, cache) = (folder.join("data"), folder.join("cache"));
        for folder in [&data, &cache] {
            let mut made = std::fs::DirBuilder::new();
            made.recursive(true).mode(0o700).create(folder)?;
        }
        let session = webkit::NetworkSession::new(data.to_str(), cache.to_str());
        // Cookies are only kept in memory unless told otherwise.
        if let Some(cookies) = session.cookie_manager() {
            cookies.set_persistent_storage(
                &data.join("cookies.sqlite").to_string_lossy(),
                webkit::CookiePersistentStorage::Sqlite,
            );
        }
        if let Some(kept) = session.website_data_manager() {
            kept.set_favicons_enabled(true);
        }
        let w = Rc::downgrade(self);
        session.connect_download_started(move |_, download| {
            if let Some(w) = w.upgrade() {
                w.ask_where_to_save(download);
            }
        });
        Ok(session)
    }

    /// A page could otherwise save files without asking.
    fn ask_where_to_save(self: &Rc<Self>, download: &webkit::Download) {
        let w = Rc::downgrade(self);
        download.connect_decide_destination(move |download, name| {
            let Some(w) = w.upgrade() else {
                download.cancel();
                return true;
            };
            let (download, name) = (download.clone(), crate::files::plain_name(name));
            glib::spawn_future_local(async move {
                match ask::save_as(&w.window, t("chats.download"), &name).await {
                    Some(path) => {
                        // The dialog asked about a file already there.
                        download.set_allow_overwrite(true);
                        download.set_destination(&path.to_string_lossy());
                    }
                    None => download.cancel(),
                }
            });
            true
        });
        let w = Rc::downgrade(self);
        download.connect_failed(move |_, err| {
            if err.matches(webkit::DownloadError::CancelledByUser) {
                return;
            }
            if let Some(w) = w.upgrade() {
                w.say(&because(t("common.downloadFailed"), err));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_its_registered_domain() {
        assert_eq!(site("https://www.bbc.co.uk/news").unwrap(), "bbc.co.uk");
        assert_eq!(site("http://127.0.0.1:80/").unwrap(), "127.0.0.1");
        assert_eq!(site("https://api.x.com/1").unwrap(), "x.com");
        assert_eq!(site("http://localhost:3000/").unwrap(), "localhost");
        assert_eq!(site("mailto:a@b.c"), None);
    }

    #[test]
    fn mail_goes_through_its_accounts_proxy_else_the_apps() {
        let app = json!({ "mode": "socks5", "host": "app", "port": 1080 });
        let way = |account: Value| proxy_address(proxy_of(&account, &app));
        assert_eq!(way(json!({})).unwrap(), "socks5://app:1080");
        let inherits = json!({ "proxy": { "mode": "global" } });
        assert_eq!(way(inherits).unwrap(), "socks5://app:1080");
        assert_eq!(way(json!({ "proxy": { "mode": "direct" } })), None);
        let own = json!({ "proxy": { "mode": "http", "host": "own", "port": 8080 } });
        assert_eq!(way(own).unwrap(), "http://own:8080");
    }

    #[test]
    fn links_to_other_sites_leave_the_column() {
        let home = "https://x.com";
        let from = |url: &str, clicked| goes(url, clicked, true, home, home);
        assert_eq!(from("https://api.x.com/a", true), Goes::Here);
        assert_eq!(from("https://accounts.google.com/", false), Goes::Here);
        let other = "https://example.org/";
        assert_eq!(from(other, true), Goes::Outside(other.into()));
        assert_eq!(from("steam://run/1", true), Goes::Nowhere);
        assert_eq!(
            goes("mailto:a@b.c", false, false, home, home),
            Goes::Nowhere
        );
        let instagram = "https://www.instagram.com/";
        let passed = "https://l.instagram.com/?u=https%3A%2F%2Fexample.org%2F&e=1";
        assert_eq!(
            goes(passed, true, true, instagram, instagram),
            Goes::Outside(other.into())
        );
    }

    #[test]
    fn an_origin_has_no_path() {
        assert_eq!(origin("https://X.com/home?a").unwrap(), "https://x.com");
        assert_eq!(origin("http://a.test:81/b").unwrap(), "http://a.test:81");
        assert_eq!(origin("data:text/html,hi"), None);
    }

    #[test]
    fn who_may_notify_is_kept() {
        let kept = json!([
            { "origin": "https://a.test", "allowed": true },
            { "origin": "https://b.test", "allowed": false },
            { "origin": "nonsense", "allowed": true },
        ]);
        let known = [
            ("https://a.test".into(), true),
            ("https://b.test".into(), false),
        ];
        assert_eq!(read_notifiers(&kept), known);
        assert!(read_notifiers(&Value::Null).is_empty());
    }

    #[test]
    fn a_proxy_is_an_address() {
        let proxy = json!({
            "mode": "socks5", "host": "::1", "port": 1080, "username": "me", "password": "a:b@c",
        });
        let address = proxy_address(&proxy).unwrap();
        assert_eq!(address, "socks5://me:a%3Ab%40c@[::1]:1080");
        let plain = json!({ "mode": "http", "host": "proxy.test", "port": 8080 });
        assert_eq!(proxy_address(&plain).unwrap(), "http://proxy.test:8080");
        assert_eq!(proxy_address(&json!({ "mode": "off" })), None);
        assert_eq!(proxy_address(&Value::Null), None);
    }
}
