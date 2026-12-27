//! Adding an account (mail via OAuth or IMAP/SMTP, chat services, or RSS/Atom
//! feeds): a tabbed dialog with a provider rail on the left and the active form
//! on the right, matching Meron's Add Account dialog in native libadwaita.

use super::chat_dialogs::ChatSignInHandle;
use super::chats::service_name;
use super::i18n::{because, t, tf};
use super::{Mailbox, Window, is_feeds, str_of};
use adw::prelude::*;
use base64::Engine as _;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Which tab the Add Account dialog opens on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddAccountTab {
    Mail,
    Chat(Option<String>),
    Rss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabKind {
    Mail,
    Chat,
    Rss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MailProvider {
    OAuth,
    Custom,
}

/// Transport security for IMAP or SMTP, matching Meron's `MailSecurity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailSecurity {
    Tls,
    StartTls,
    None,
}

impl MailSecurity {
    fn from_port(port: u16) -> Self {
        match port {
            25 | 143 | 587 => Self::StartTls,
            3143 | 3587 => Self::None,
            _ => Self::Tls,
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "tls" => Some(Self::Tls),
            "starttls" => Some(Self::StartTls),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    fn to_index(self) -> u32 {
        match self {
            Self::Tls => 0,
            Self::StartTls => 1,
            Self::None => 2,
        }
    }

    fn from_index(index: u32) -> Self {
        match index {
            1 => Self::StartTls,
            2 => Self::None,
            _ => Self::Tls,
        }
    }

    fn flags(self) -> (bool, bool) {
        match self {
            Self::Tls => (true, false),
            Self::StartTls => (false, true),
            Self::None => (false, false),
        }
    }
}

/// A provider whose accounts sign in in the browser: the core's name for
/// it, the one people know it by, and the button label / icon resource.
struct Provider {
    id: &'static str,
    name: &'static str,
    button_name: &'static str,
    icon_resource: &'static str,
}

static PROVIDERS: [Provider; 2] = [
    Provider {
        id: "gmail",
        name: "Google",
        button_name: "Google",
        icon_resource: "/jp/nonbili/meron/icons/meron-google.svg",
    },
    Provider {
        id: "outlook",
        name: "Microsoft",
        button_name: "Outlook",
        icon_resource: "/jp/nonbili/meron/icons/meron-microsoft.svg",
    },
];

/// An account's id: its address, as Meron's other apps make it.
fn account_id(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Implicit TLS or STARTTLS for a port, as the desktop app picks them: the
/// server's own settings say STARTTLS where it uses that on this very port,
/// otherwise the port's usual one decides. Local test ports stay unencrypted.
pub fn security(port: u16, starttls_port: Option<u16>) -> (bool, bool) {
    match port {
        3143 | 3587 => (false, false),
        143 | 25 | 587 => (false, true),
        _ if starttls_port == Some(port) => (false, true),
        _ => (true, false),
    }
}

/// One server, as the reconnect/alias forms show it.
pub struct Server {
    pub host: adw::EntryRow,
    pub port: adw::SpinRow,
    /// The port the lookup said this server uses STARTTLS on. Once the port
    /// is changed by hand, that port's usual security applies instead.
    starttls_port: Cell<Option<u16>>,
}

impl Server {
    pub fn new(title: &str, port: u16) -> Server {
        Server {
            host: adw::EntryRow::builder().title(title).build(),
            port: adw::SpinRow::builder()
                .title(t("accounts.fields.port"))
                .adjustment(&gtk::Adjustment::new(
                    port.into(),
                    1.0,
                    65535.0,
                    1.0,
                    10.0,
                    0.0,
                ))
                .build(),
            starttls_port: Cell::new(None),
        }
    }

    pub fn fill(&self, host: &Value, port: &Value, security: &Value) {
        self.host.set_text(host.as_str().unwrap_or_default());
        if let Some(port) = port.as_u64() {
            self.port.set_value(port as f64);
        }
        let starttls = security.as_str() == Some("starttls");
        self.starttls_port
            .set(starttls.then(|| self.port.value() as u16));
    }

    /// Host, port, implicit TLS and STARTTLS.
    pub fn settings(&self) -> (String, u16, bool, bool) {
        let port = self.port.value() as u16;
        let (tls, starttls) = security(port, self.starttls_port.get());
        (self.host.text().trim().to_string(), port, tls, starttls)
    }
}

/// One server in the Add Account IMAP/SMTP advanced section, tracking user
/// edits so autodiscovery never overwrites fields the user already typed and
/// port edits auto-select security until security is edited by hand.
struct CustomServer {
    host: adw::EntryRow,
    port: adw::SpinRow,
    security: adw::ComboRow,
    default_port: u16,
    host_touched: Cell<bool>,
    port_touched: Cell<bool>,
    security_touched: Cell<bool>,
    syncing: Cell<bool>,
}

impl CustomServer {
    fn new(host_title: &str, default_port: u16, security_title: &str) -> Rc<Self> {
        let host = adw::EntryRow::builder().title(host_title).build();
        let port = adw::SpinRow::builder()
            .title(t("accounts.fields.port"))
            .adjustment(&gtk::Adjustment::new(
                default_port.into(),
                1.0,
                65535.0,
                1.0,
                10.0,
                0.0,
            ))
            .build();
        let security = adw::ComboRow::builder()
            .title(security_title)
            .model(&gtk::StringList::new(&[
                "TLS",
                "STARTTLS",
                t("accounts.security.none"),
            ]))
            .selected(MailSecurity::from_port(default_port).to_index())
            .build();
        let this = Rc::new(Self {
            host,
            port,
            security,
            default_port,
            host_touched: Cell::new(false),
            port_touched: Cell::new(false),
            security_touched: Cell::new(false),
            syncing: Cell::new(false),
        });
        let weak = Rc::downgrade(&this);
        this.host.connect_changed(move |entry| {
            if let Some(this) = weak.upgrade()
                && !this.syncing.get()
            {
                this.host_touched.set(!entry.text().trim().is_empty());
            }
        });
        let weak = Rc::downgrade(&this);
        this.port.connect_value_notify(move |spin| {
            if let Some(this) = weak.upgrade()
                && !this.syncing.get()
            {
                this.port_touched.set(true);
                if !this.security_touched.get() {
                    let port = spin.value() as u16;
                    this.syncing.set(true);
                    this.security
                        .set_selected(MailSecurity::from_port(port).to_index());
                    this.syncing.set(false);
                }
            }
        });
        let weak = Rc::downgrade(&this);
        this.security.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade()
                && !this.syncing.get()
            {
                this.security_touched.set(true);
            }
        });
        this
    }

    /// Drop what was found for another address, whose server the next
    /// password must not go to. What was set by hand stays.
    fn forget_discovery(&self) {
        if self.host_touched.get() {
            return;
        }
        self.syncing.set(true);
        self.host.set_text("");
        if !self.port_touched.get() {
            self.port.set_value(self.default_port.into());
            if !self.security_touched.get() {
                self.security
                    .set_selected(MailSecurity::from_port(self.default_port).to_index());
            }
        }
        self.syncing.set(false);
    }

    fn apply_discovery(&self, host: &Value, port: &Value, security: &Value) {
        let host_str = host.as_str().unwrap_or_default();
        let discovered_port = port.as_u64().unwrap_or(0) as u16;
        let discovered_security = security.as_str().and_then(MailSecurity::from_str);
        self.syncing.set(true);
        if !self.host_touched.get() && !host_str.is_empty() {
            self.host.set_text(host_str);
        }
        if !self.host_touched.get() && !self.port_touched.get() && discovered_port > 0 {
            self.port.set_value(discovered_port.into());
            if !self.security_touched.get() {
                let sec =
                    discovered_security.unwrap_or_else(|| MailSecurity::from_port(discovered_port));
                self.security.set_selected(sec.to_index());
            }
        }
        self.syncing.set(false);
    }

    fn settings(&self) -> (String, u16, bool, bool) {
        let port = self.port.value() as u16;
        let (tls, starttls) = MailSecurity::from_index(self.security.selected()).flags();
        (self.host.text().trim().to_string(), port, tls, starttls)
    }
}

/// Next available default name for a new RSS account ("Feeds", "Feeds 2", ...),
/// matching Meron's `nextRssAccountDisplayName`.
fn next_rss_account_name(existing_names: &[String]) -> String {
    let taken = |candidate: &str| {
        existing_names
            .iter()
            .any(|name| name.trim().eq_ignore_ascii_case(candidate))
    };
    if !taken(t("sync.categories.rss")) {
        return t("sync.categories.rss").to_string();
    }
    for n in 2.. {
        let candidate = format!("{} {n}", t("sync.categories.rss"));
        if !taken(&candidate) {
            return candidate;
        }
    }
    t("sync.categories.rss").to_string()
}

/// Normalize a feed URL typed without a scheme.
fn normalize_feed_url(typed: &str) -> Option<String> {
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

/// Retention limits offered in the feed settings dropdown.
const FEED_LIMITS: [u64; 7] = [0, 50, 100, 200, 500, 1000, 5000];

fn feed_limit_label(limit: u64) -> String {
    match limit {
        0 => t("feeds.settings.all").to_string(),
        n => format!("{}: {n}", t("feeds.settings.retention")),
    }
}

/// A tab button in the top account-type bar.
fn tab_button(icon_name: &str, title: &str) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.set_halign(gtk::Align::Center);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(15);
    let text = gtk::Label::new(Some(title));
    content.append(&icon);
    content.append(&text);
    gtk::Button::builder()
        .child(&content)
        .css_classes(["flat", "add-account-tab"])
        .build()
}

/// A chat service's own mark, from Simple Icons (CC0) as in Meron.
pub fn service_icon(service: &str) -> &'static str {
    match service {
        "telegram" => "meron-telegram",
        "signal" => "meron-signal",
        "matrix" => "meron-matrix",
        _ => "user-available-symbolic",
    }
}

/// A provider or chat-service button in the left navigation rail.
fn rail_button(icon_name: &str, title: &str, description: Option<&str>) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    // The image is the tile itself: it centers the icon, where a box would
    // pack it to the start.
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(16);
    icon.set_valign(gtk::Align::Center);
    icon.add_css_class("add-account-rail-icon");

    let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    let label = gtk::Label::builder()
        .label(title)
        .halign(gtk::Align::Start)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["add-account-rail-title"])
        .build();
    text.append(&label);
    if let Some(desc) = description {
        let sub = gtk::Label::builder()
            .label(desc)
            .halign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "dim-label"])
            .build();
        text.append(&sub);
    }

    row.append(&icon);
    row.append(&text);
    gtk::Button::builder()
        .child(&row)
        .css_classes(["flat", "add-account-rail-item"])
        .build()
}

/// Section heading + subtitle at the top of a form pane.
fn section_header(title: &str, subtitle: Option<&str>) -> gtk::Box {
    let head = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let heading = gtk::Label::builder()
        .label(title)
        .halign(gtk::Align::Start)
        .css_classes(["title-4"])
        .build();
    head.append(&heading);
    if let Some(sub) = subtitle {
        let desc = gtk::Label::builder()
            .label(sub)
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        head.append(&desc);
    }
    head
}

/// Inline error callout, matching Meron's `AccountDialogError`.
fn error_box() -> (gtk::Box, gtk::Label) {
    let box_ = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    box_.add_css_class("add-account-error");
    box_.set_visible(false);
    let icon = gtk::Image::from_icon_name("dialog-error-symbolic");
    icon.set_valign(gtk::Align::Start);
    icon.set_margin_top(2);
    let label = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .hexpand(true)
        .wrap(true)
        .xalign(0.0)
        .selectable(true)
        .build();
    box_.append(&icon);
    box_.append(&label);
    (box_, label)
}

/// A collapsible disclosure toggle button with rotating chevron, matching
/// Meron's `Advanced server settings` / `Feed settings` disclosures.
fn disclosure_toggle(title: &str) -> (gtk::Button, gtk::Image) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let chevron = gtk::Image::from_icon_name("pan-end-symbolic");
    chevron.set_pixel_size(14);
    let label = gtk::Label::builder()
        .label(title)
        .css_classes(["caption-heading", "dim-label"])
        .build();
    row.append(&chevron);
    row.append(&label);
    let button = gtk::Button::builder()
        .child(&row)
        .halign(gtk::Align::Start)
        .css_classes(["flat", "add-account-disclosure"])
        .build();
    (button, chevron)
}

impl Window {
    // feature: accounts.password
    // feature: accounts.autodiscover
    /// Open the Add Account dialog on the Mail tab.
    pub fn add_account(self: Rc<Self>) {
        self.add_account_on(AddAccountTab::Mail);
    }

    /// Open the Add Account dialog on a specific tab (Mail, Chat, or RSS).
    pub fn add_account_on(self: Rc<Self>, initial: AddAccountTab) {
        let fixed_hosts = self
            .server()
            .is_some_and(|server| server.has_own_mailboxes());
        let offers_oauth = self.core.offers("oauth.authorizeUrl");
        let offers_feeds = self.core.offers("account.addRss");
        let chat_services = self.chats.services.borrow().clone();
        let has_chat = !chat_services.is_empty();

        // Available top-level tabs, in Meron's order: Mail, Chat, RSS.
        let mut tabs = vec![TabKind::Mail];
        if has_chat {
            tabs.push(TabKind::Chat);
        }
        if offers_feeds {
            tabs.push(TabKind::Rss);
        }

        // Mail providers: on a Meron server with fixed mailboxes, only IMAP/SMTP
        // is offered and the left provider rail is hidden.
        let show_mail_rail = !fixed_hosts;

        let initial_tab = match &initial {
            AddAccountTab::Chat(_) if has_chat => TabKind::Chat,
            AddAccountTab::Rss if offers_feeds => TabKind::Rss,
            _ => TabKind::Mail,
        };
        let initial_chat_service = match initial {
            AddAccountTab::Chat(service) if has_chat => service,
            _ => None,
        };
        // Default to OAuth when available, otherwise IMAP/SMTP.
        let initial_mail_provider = if !fixed_hosts && offers_oauth {
            MailProvider::OAuth
        } else {
            MailProvider::Custom
        };

        let active_tab = Rc::new(Cell::new(initial_tab));
        let active_mail_provider = Rc::new(Cell::new(initial_mail_provider));
        let active_chat_service: Rc<RefCell<Option<String>>> =
            Rc::new(RefCell::new(initial_chat_service.clone()));
        let active_chat_handle: Rc<RefCell<Option<ChatSignInHandle>>> = Rc::new(RefCell::new(None));

        // ── Header & Tabs ────────────────────────────────────────────────────
        let header = adw::HeaderBar::new();

        let tab_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        tab_bar.add_css_class("add-account-tabs");
        let mut tab_buttons: Vec<(TabKind, gtk::Button)> = Vec::new();
        for &kind in &tabs {
            let (icon, label) = match kind {
                TabKind::Mail => ("mail-unread-symbolic", t("accounts.setup.mailTab")),
                TabKind::Chat => ("chat-message-new-symbolic", t("chats.tab")),
                TabKind::Rss => ("application-rss+xml-symbolic", "RSS"),
            };
            let btn = tab_button(icon, label);
            tab_bar.append(&btn);
            tab_buttons.push((kind, btn));
        }

        // ── Left Provider / Service Rail ─────────────────────────────────────
        let rail = gtk::Box::new(gtk::Orientation::Vertical, 4);
        rail.add_css_class("add-account-rail");
        rail.set_width_request(188);
        // Its labels expand, which would have it share the forms' width.
        rail.set_hexpand(false);

        let mail_rail_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let oauth_rail_btn = rail_button(
            "dialog-password-symbolic",
            "OAuth",
            Some(t("accounts.providers.oauthDescription")),
        );
        let custom_rail_btn = rail_button(
            "mail-unread-symbolic",
            "IMAP / SMTP",
            Some(t("accounts.providers.customDescription")),
        );
        mail_rail_box.append(&oauth_rail_btn);
        mail_rail_box.append(&custom_rail_btn);

        let chat_rail_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let chat_rail_buttons: Vec<(String, gtk::Button)> = chat_services
            .iter()
            .map(|service| {
                let btn = rail_button(service_icon(service), service_name(service), None);
                chat_rail_box.append(&btn);
                (service.clone(), btn)
            })
            .collect();

        rail.append(&mail_rail_box);
        rail.append(&chat_rail_box);
        let rail_sep = gtk::Separator::new(gtk::Orientation::Vertical);

        // ── Footer Buttons ───────────────────────────────────────────────────
        let cancel_btn = gtk::Button::with_label(t("buttons.cancel"));
        let save_btn = gtk::Button::builder()
            .label(t("accounts.actions.saveAccount"))
            .css_classes(["suggested-action"])
            .sensitive(false)
            .build();
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.add_css_class("add-account-footer");
        footer.set_halign(gtk::Align::End);
        footer.append(&cancel_btn);
        footer.append(&save_btn);
        let footer_wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
        footer_wrap.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        footer_wrap.append(&footer);

        // ── Stack of Right-Hand Panels ───────────────────────────────────────
        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::None);
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        // 1) OAuth Panel ──────────────────────────────────────────────────────
        let oauth_panel = gtk::Box::new(gtk::Orientation::Vertical, 16);
        oauth_panel.add_css_class("add-account-pane");
        oauth_panel.append(&section_header(
            "OAuth",
            Some(t("accounts.providers.oauthDescription")),
        ));

        let oauth_buttons_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let oauth_buttons: Vec<(&'static Provider, gtk::Button)> = PROVIDERS
            .iter()
            .map(|provider| {
                let inner = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                inner.set_halign(gtk::Align::Center);
                let icon = gtk::Image::from_resource(provider.icon_resource);
                icon.set_pixel_size(18);
                let text = gtk::Label::new(Some(&tf(
                    "accounts.oauth.signInWith",
                    &[("provider", &provider.button_name)],
                )));
                inner.append(&icon);
                inner.append(&text);
                let btn = gtk::Button::builder()
                    .child(&inner)
                    .sensitive(offers_oauth)
                    .css_classes(["add-account-oauth-button"])
                    .build();
                oauth_buttons_box.append(&btn);
                (provider, btn)
            })
            .collect();
        oauth_panel.append(&oauth_buttons_box);

        let oauth_waiting = gtk::Label::builder()
            .halign(gtk::Align::Center)
            .wrap(true)
            .visible(false)
            .css_classes(["caption", "accent"])
            .build();
        oauth_panel.append(&oauth_waiting);

        if !offers_oauth {
            let note = gtk::Label::builder()
                .label(t("gnome.account.browserSignInHint"))
                .halign(gtk::Align::Start)
                .wrap(true)
                .xalign(0.0)
                .css_classes(["caption", "dim-label"])
                .build();
            oauth_panel.append(&note);
        }

        let (oauth_error_box, oauth_error_label) = error_box();
        oauth_panel.append(&oauth_error_box);

        let oauth_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&oauth_panel)
            .build();
        stack.add_named(&oauth_scroll, Some("oauth"));

        // 2) IMAP / SMTP Panel ────────────────────────────────────────────────
        let custom_panel = gtk::Box::new(gtk::Orientation::Vertical, 14);
        custom_panel.add_css_class("add-account-pane");
        custom_panel.append(&section_header(
            "IMAP / SMTP",
            Some(t("accounts.providers.customDescription")),
        ));

        let email = adw::EntryRow::builder()
            .title(t("accounts.fields.emailAddress"))
            .input_purpose(gtk::InputPurpose::Email)
            .build();
        let password = adw::PasswordEntryRow::builder()
            .title(t("accounts.fields.password"))
            .build();
        let sender_name = adw::EntryRow::builder()
            .title(t("accounts.fields.senderNameOutgoing"))
            .build();

        let email_group = adw::PreferencesGroup::new();
        email_group.add(&email);
        custom_panel.append(&email_group);

        // Live autodiscovery status line right below Email Address.
        let discover_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        discover_row.set_visible(false);
        discover_row.set_margin_start(4);
        let discover_spinner = adw::Spinner::new();
        discover_spinner.set_size_request(14, 14);
        discover_spinner.set_visible(false);
        let discover_label = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .wrap(true)
            .xalign(0.0)
            .css_classes(["caption"])
            .build();
        discover_row.append(&discover_spinner);
        discover_row.append(&discover_label);
        custom_panel.append(&discover_row);

        let pass_group = adw::PreferencesGroup::new();
        pass_group.add(&password);
        custom_panel.append(&pass_group);

        // "Sign in with Google / Outlook instead" info card.
        let sign_in_hint_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        sign_in_hint_box.add_css_class("add-account-hint");
        sign_in_hint_box.set_visible(false);
        let sign_in_hint_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
        sign_in_hint_icon.set_valign(gtk::Align::Start);
        sign_in_hint_icon.set_margin_top(2);
        sign_in_hint_icon.add_css_class("accent");
        let sign_in_hint_col = gtk::Box::new(gtk::Orientation::Vertical, 6);
        sign_in_hint_col.set_hexpand(true);
        let sign_in_hint_text = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .wrap(true)
            .xalign(0.0)
            .css_classes(["caption"])
            .build();
        let sign_in_hint_btn = gtk::Button::builder()
            .halign(gtk::Align::Start)
            .css_classes(["flat", "accent", "add-account-inline-link"])
            .build();
        sign_in_hint_col.append(&sign_in_hint_text);
        sign_in_hint_col.append(&sign_in_hint_btn);
        sign_in_hint_box.append(&sign_in_hint_icon);
        sign_in_hint_box.append(&sign_in_hint_col);
        custom_panel.append(&sign_in_hint_box);
        let sign_in_hint_provider: Rc<RefCell<Option<&'static str>>> = Rc::new(RefCell::new(None));

        // App-password info card.
        let app_pw_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        app_pw_box.add_css_class("add-account-hint");
        app_pw_box.set_visible(false);
        let app_pw_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
        app_pw_icon.set_valign(gtk::Align::Start);
        app_pw_icon.set_margin_top(2);
        app_pw_icon.add_css_class("accent");
        let app_pw_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
        app_pw_col.set_hexpand(true);
        let app_pw_text = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .wrap(true)
            .xalign(0.0)
            .css_classes(["caption"])
            .build();
        let app_pw_link = gtk::LinkButton::builder()
            .label(t("accounts.createAppPassword"))
            .halign(gtk::Align::Start)
            .visible(false)
            .css_classes(["add-account-inline-link"])
            .build();
        app_pw_col.append(&app_pw_text);
        app_pw_col.append(&app_pw_link);
        app_pw_box.append(&app_pw_icon);
        app_pw_box.append(&app_pw_col);
        custom_panel.append(&app_pw_box);

        let sender_group = adw::PreferencesGroup::new();
        sender_group.add(&sender_name);
        custom_panel.append(&sender_group);

        // Collapsible Advanced Server Settings.
        let (adv_toggle, adv_chevron) = disclosure_toggle(t("accounts.advancedServerSettings"));
        let adv_open = Rc::new(Cell::new(false));
        let adv_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .build();
        let adv_body = gtk::Box::new(gtk::Orientation::Vertical, 12);

        let display_name = adw::EntryRow::builder()
            .title(t("accounts.fields.displayNameMeronOnly"))
            .build();
        let display_group = adw::PreferencesGroup::new();
        display_group.add(&display_name);
        adv_body.append(&display_group);

        let imap = CustomServer::new(
            t("accounts.fields.imapHost"),
            993,
            t("accounts.fields.imapSecurity"),
        );
        let smtp = CustomServer::new(
            t("accounts.fields.smtpHost"),
            465,
            t("accounts.fields.smtpSecurity"),
        );
        let username = adw::EntryRow::builder()
            .title(t("accounts.fields.username"))
            .build();
        let username_touched = Rc::new(Cell::new(false));
        let username_syncing = Rc::new(Cell::new(false));
        {
            let (touched, syncing) = (username_touched.clone(), username_syncing.clone());
            username.connect_changed(move |entry| {
                if !syncing.get() {
                    touched.set(!entry.text().trim().is_empty());
                }
            });
        }

        if !fixed_hosts {
            let imap_group = adw::PreferencesGroup::new();
            imap_group.add(&imap.host);
            imap_group.add(&imap.port);
            imap_group.add(&imap.security);
            adv_body.append(&imap_group);

            let smtp_group = adw::PreferencesGroup::new();
            smtp_group.add(&smtp.host);
            smtp_group.add(&smtp.port);
            smtp_group.add(&smtp.security);
            adv_body.append(&smtp_group);

            let user_group = adw::PreferencesGroup::new();
            user_group.add(&username);
            adv_body.append(&user_group);
        }

        adv_revealer.set_child(Some(&adv_body));
        custom_panel.append(&adv_toggle);
        custom_panel.append(&adv_revealer);

        let set_adv_open: Rc<dyn Fn(bool)> = {
            let (adv_open, adv_revealer, adv_chevron) =
                (adv_open.clone(), adv_revealer.clone(), adv_chevron.clone());
            Rc::new(move |open: bool| {
                adv_open.set(open);
                adv_revealer.set_reveal_child(open);
                adv_chevron.set_icon_name(Some(if open {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            })
        };
        {
            let (adv_open, set_adv_open) = (adv_open.clone(), set_adv_open.clone());
            adv_toggle.connect_clicked(move |_| set_adv_open(!adv_open.get()));
        }

        let (custom_error_box, custom_error_label) = error_box();
        custom_panel.append(&custom_error_box);

        let custom_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&custom_panel)
            .build();
        stack.add_named(&custom_scroll, Some("custom"));

        // 3) Chat Panel ───────────────────────────────────────────────────────
        let chat_panel = gtk::Box::new(gtk::Orientation::Vertical, 14);
        chat_panel.add_css_class("add-account-pane");
        let chat_title = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .css_classes(["title-4"])
            .visible(false)
            .build();
        let chat_empty = gtk::Label::builder()
            .label(t("chats.pickService"))
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .css_classes(["dim-label"])
            .build();
        let chat_body = gtk::Box::new(gtk::Orientation::Vertical, 14);
        chat_body.set_visible(false);
        chat_panel.append(&chat_title);
        chat_panel.append(&chat_empty);
        chat_panel.append(&chat_body);

        let chat_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&chat_panel)
            .build();
        stack.add_named(&chat_scroll, Some("chat"));

        // 4) RSS Panel ────────────────────────────────────────────────────────
        let existing_rss_names: Vec<String> = self
            .accounts
            .borrow()
            .iter()
            .filter(|a| is_feeds(a))
            .map(|a| str_of(a, "display_name"))
            .collect();
        let default_rss_name = next_rss_account_name(&existing_rss_names);

        let rss_panel = gtk::Box::new(gtk::Orientation::Vertical, 14);
        rss_panel.add_css_class("add-account-pane");
        rss_panel.append(&section_header(
            "RSS / Atom",
            Some(t("accounts.providers.rssDescription")),
        ));

        let rss_name = adw::EntryRow::builder()
            .title(t("accounts.fields.accountName"))
            .text(&default_rss_name)
            .build();
        let rss_url = adw::EntryRow::builder()
            .title(t("accounts.fields.firstFeedUrl"))
            .input_purpose(gtk::InputPurpose::Url)
            .build();
        let rss_group = adw::PreferencesGroup::builder()
            .description(t("accounts.setup.feedAccountHint"))
            .build();
        rss_group.add(&rss_name);
        rss_group.add(&rss_url);
        rss_panel.append(&rss_group);

        // Collapsible Feed Settings (shown only when a First Feed URL is typed).
        let feed_settings_wrap = gtk::Box::new(gtk::Orientation::Vertical, 10);
        feed_settings_wrap.set_visible(false);
        let (feed_toggle, feed_chevron) = disclosure_toggle(t("feeds.settings.title"));
        let feed_open = Rc::new(Cell::new(false));
        let feed_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .build();
        let feed_body = gtk::Box::new(gtk::Orientation::Vertical, 12);

        let feed_allowlist = adw::EntryRow::builder()
            .title(t("feeds.settings.allowlist"))
            .build();
        let feed_blocklist = adw::EntryRow::builder()
            .title(t("feeds.settings.blocklist"))
            .build();
        let feed_filter_group = adw::PreferencesGroup::builder()
            .description(t("feeds.settings.filterHint"))
            .build();
        feed_filter_group.add(&feed_allowlist);
        feed_filter_group.add(&feed_blocklist);
        feed_body.append(&feed_filter_group);

        let feed_offline = adw::SwitchRow::builder()
            .title(t("feeds.settings.offline"))
            .build();
        let mut retention_labels = vec![t("feeds.settings.all").to_string()];
        retention_labels.extend(FEED_LIMITS.iter().map(|&n| feed_limit_label(n)));
        let retention_refs: Vec<&str> = retention_labels.iter().map(String::as_str).collect();
        let feed_retention = adw::ComboRow::builder()
            .title(t("feeds.settings.retention"))
            .subtitle(t("feeds.settings.retentionHint"))
            .model(&gtk::StringList::new(&retention_refs))
            .selected(0)
            .build();
        let feed_articles_group = adw::PreferencesGroup::builder()
            .title(t("feeds.settings.articles"))
            .build();
        feed_articles_group.add(&feed_offline);
        feed_articles_group.add(&feed_retention);
        feed_body.append(&feed_articles_group);

        feed_revealer.set_child(Some(&feed_body));
        feed_settings_wrap.append(&feed_toggle);
        feed_settings_wrap.append(&feed_revealer);
        rss_panel.append(&feed_settings_wrap);

        {
            let (feed_open, feed_revealer, feed_chevron) = (
                feed_open.clone(),
                feed_revealer.clone(),
                feed_chevron.clone(),
            );
            feed_toggle.connect_clicked(move |_| {
                let next = !feed_open.get();
                feed_open.set(next);
                feed_revealer.set_reveal_child(next);
                feed_chevron.set_icon_name(Some(if next {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            });
        }

        let (rss_error_box, rss_error_label) = error_box();
        rss_panel.append(&rss_error_box);

        let rss_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&rss_panel)
            .build();
        stack.add_named(&rss_scroll, Some("rss"));

        // ── Assemble Dialog Shell ────────────────────────────────────────────
        let body_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body_row.set_vexpand(true);
        body_row.append(&rail);
        body_row.append(&rail_sep);
        body_row.append(&stack);

        let content = adw::ToolbarView::new();
        content.add_top_bar(&header);
        if tabs.len() > 1 {
            let tabs_wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
            tabs_wrap.append(&tab_bar);
            tabs_wrap.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            content.add_top_bar(&tabs_wrap);
        }
        content.set_content(Some(&body_row));
        content.add_bottom_bar(&footer_wrap);

        let dialog = adw::Dialog::builder()
            .title(t("accounts.actions.addAccount"))
            .content_width(720)
            .content_height(560)
            .width_request(360)
            .height_request(240)
            .child(&content)
            .build();
        // Beside the rail, the forms don't fit a narrow window: they go below.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            500.0,
            adw::LengthUnit::Sp,
        ));
        narrow.add_setter(
            &body_row,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        narrow.add_setter(
            &rail_sep,
            "orientation",
            Some(&gtk::Orientation::Horizontal.to_value()),
        );
        dialog.add_breakpoint(narrow);

        // ── State Sync (tabs, rail, footer button sensitivity) ───────────────
        let saving = Rc::new(Cell::new(false));
        let signing_in_oauth = Rc::new(Cell::new(false));

        let update_save_button: Rc<dyn Fn()> = {
            let (active_tab, active_mail_provider, saving, signing_in_oauth, save_btn) = (
                active_tab.clone(),
                active_mail_provider.clone(),
                saving.clone(),
                signing_in_oauth.clone(),
                save_btn.clone(),
            );
            let (tab_bar, rail, stack) = (tab_bar.clone(), rail.clone(), stack.clone());
            let (email, password, rss_name, rss_url) = (
                email.clone(),
                password.clone(),
                rss_name.clone(),
                rss_url.clone(),
            );
            Rc::new(move || {
                // Nothing else is started or edited while an account is being
                // added: the dialog closes once it is, and what was typed must
                // stay what is sent.
                let idle = !saving.get() && !signing_in_oauth.get();
                tab_bar.set_sensitive(idle);
                rail.set_sensitive(idle);
                stack.set_sensitive(idle);
                let tab = active_tab.get();
                let show_save = match tab {
                    TabKind::Mail => active_mail_provider.get() == MailProvider::Custom,
                    TabKind::Rss => true,
                    TabKind::Chat => false,
                };
                save_btn.set_visible(show_save);
                if !show_save {
                    // Nor can Ctrl+Enter press it.
                    save_btn.set_sensitive(false);
                    return;
                }
                let ready = match tab {
                    TabKind::Mail => email.text().contains('@') && !password.text().is_empty(),
                    TabKind::Rss => {
                        let url_text = rss_url.text();
                        let url_ok =
                            url_text.trim().is_empty() || normalize_feed_url(&url_text).is_some();
                        !rss_name.text().trim().is_empty() && url_ok
                    }
                    TabKind::Chat => false,
                };
                save_btn.set_sensitive(ready && idle);
            })
        };

        let cancel_chat: Rc<dyn Fn()> = {
            let handle = active_chat_handle.clone();
            Rc::new(move || {
                if let Some(h) = handle.borrow_mut().take() {
                    h.cancel();
                }
            })
        };

        let select_chat_service: Rc<dyn Fn(Option<String>)> = {
            let w = self.clone();
            let (
                active_chat_service,
                active_chat_handle,
                cancel_chat,
                chat_rail_buttons,
                chat_title,
                chat_empty,
                chat_body,
                dialog,
            ) = (
                active_chat_service.clone(),
                active_chat_handle.clone(),
                cancel_chat.clone(),
                chat_rail_buttons.clone(),
                chat_title.clone(),
                chat_empty.clone(),
                chat_body.clone(),
                dialog.downgrade(),
            );
            Rc::new(move |service: Option<String>| {
                let same = *active_chat_service.borrow() == service
                    && active_chat_handle.borrow().is_some();
                if same {
                    return;
                }
                cancel_chat();
                active_chat_service.replace(service.clone());
                for (id, btn) in &chat_rail_buttons {
                    if service.as_deref() == Some(id.as_str()) {
                        btn.add_css_class("active");
                    } else {
                        btn.remove_css_class("active");
                    }
                }
                match service {
                    Some(service) => {
                        chat_title.set_label(service_name(&service));
                        chat_title.set_visible(true);
                        chat_empty.set_visible(false);
                        chat_body.set_visible(true);
                        let closing = dialog.clone();
                        let handle = w.mount_chat_sign_in(&service, &chat_body, move || {
                            if let Some(dialog) = closing.upgrade() {
                                dialog.close();
                            }
                        });
                        active_chat_handle.replace(Some(handle));
                    }
                    None => {
                        chat_title.set_visible(false);
                        chat_empty.set_visible(true);
                        chat_body.set_visible(false);
                    }
                }
            })
        };

        let sync_view: Rc<dyn Fn()> = {
            let (
                active_tab,
                active_mail_provider,
                tab_buttons,
                rail,
                rail_sep,
                mail_rail_box,
                chat_rail_box,
                oauth_rail_btn,
                custom_rail_btn,
                stack,
                update_save_button,
            ) = (
                active_tab.clone(),
                active_mail_provider.clone(),
                tab_buttons.clone(),
                rail.clone(),
                rail_sep.clone(),
                mail_rail_box.clone(),
                chat_rail_box.clone(),
                oauth_rail_btn.clone(),
                custom_rail_btn.clone(),
                stack.clone(),
                update_save_button.clone(),
            );
            Rc::new(move || {
                let tab = active_tab.get();
                let provider = active_mail_provider.get();
                for (kind, btn) in &tab_buttons {
                    if *kind == tab {
                        btn.add_css_class("active");
                    } else {
                        btn.remove_css_class("active");
                    }
                }
                let show_rail = match tab {
                    TabKind::Mail => show_mail_rail,
                    TabKind::Chat => has_chat,
                    TabKind::Rss => false,
                };
                rail.set_visible(show_rail);
                rail_sep.set_visible(show_rail);
                mail_rail_box.set_visible(tab == TabKind::Mail);
                chat_rail_box.set_visible(tab == TabKind::Chat);

                if provider == MailProvider::OAuth {
                    oauth_rail_btn.add_css_class("active");
                    custom_rail_btn.remove_css_class("active");
                } else {
                    custom_rail_btn.add_css_class("active");
                    oauth_rail_btn.remove_css_class("active");
                }

                let page = match tab {
                    TabKind::Mail => match provider {
                        MailProvider::OAuth => "oauth",
                        MailProvider::Custom => "custom",
                    },
                    TabKind::Chat => "chat",
                    TabKind::Rss => "rss",
                };
                stack.set_visible_child_name(page);
                update_save_button();
            })
        };

        // Wire top tabs.
        for (kind, btn) in &tab_buttons {
            let kind = *kind;
            let (active_tab, sync_view, cancel_chat, active_chat_service, select_chat_service) = (
                active_tab.clone(),
                sync_view.clone(),
                cancel_chat.clone(),
                active_chat_service.clone(),
                select_chat_service.clone(),
            );
            btn.connect_clicked(move |_| {
                if active_tab.get() == kind {
                    return;
                }
                if active_tab.get() == TabKind::Chat {
                    cancel_chat();
                }
                active_tab.set(kind);
                sync_view();
                if kind == TabKind::Chat {
                    let chosen = active_chat_service.borrow().clone();
                    select_chat_service(chosen);
                }
            });
        }

        // Wire Mail provider rail.
        {
            let (active_mail_provider, sync_view) =
                (active_mail_provider.clone(), sync_view.clone());
            oauth_rail_btn.connect_clicked(move |_| {
                active_mail_provider.set(MailProvider::OAuth);
                sync_view();
            });
        }
        {
            let (active_mail_provider, sync_view, email) = (
                active_mail_provider.clone(),
                sync_view.clone(),
                email.clone(),
            );
            custom_rail_btn.connect_clicked(move |_| {
                active_mail_provider.set(MailProvider::Custom);
                sync_view();
                email.grab_focus();
            });
        }

        // Wire Chat service rail.
        for (service, btn) in &chat_rail_buttons {
            let (service, select_chat_service) = (service.clone(), select_chat_service.clone());
            btn.connect_clicked(move |_| {
                select_chat_service(Some(service.clone()));
            });
        }

        // ── OAuth Sign-In Flow ───────────────────────────────────────────────
        // feature: accounts.oauth
        let start_oauth: Rc<dyn Fn(&'static Provider)> = {
            let w = self.clone();
            let (
                dialog,
                signing_in_oauth,
                oauth_buttons,
                oauth_waiting,
                oauth_error_box,
                oauth_error_label,
                email,
                update_save_button,
            ) = (
                dialog.clone(),
                signing_in_oauth.clone(),
                oauth_buttons.clone(),
                oauth_waiting.clone(),
                oauth_error_box.clone(),
                oauth_error_label.clone(),
                email.clone(),
                update_save_button.clone(),
            );
            Rc::new(move |provider: &'static Provider| {
                if !offers_oauth || signing_in_oauth.replace(true) {
                    return;
                }
                update_save_button();
                oauth_error_box.set_visible(false);
                oauth_waiting.set_label(&tf(
                    "accounts.oauth.waitingForSignIn",
                    &[("provider", &provider.name)],
                ));
                oauth_waiting.set_visible(true);
                for (_, btn) in &oauth_buttons {
                    btn.set_sensitive(false);
                }

                let finish_ui = {
                    let (signing_in_oauth, oauth_buttons, oauth_waiting, update_save_button) = (
                        signing_in_oauth.clone(),
                        oauth_buttons.clone(),
                        oauth_waiting.clone(),
                        update_save_button.clone(),
                    );
                    move || {
                        signing_in_oauth.set(false);
                        update_save_button();
                        oauth_waiting.set_visible(false);
                        for (_, btn) in &oauth_buttons {
                            btn.set_sensitive(offers_oauth);
                        }
                    }
                };
                let failed = {
                    let (oauth_error_box, oauth_error_label) =
                        (oauth_error_box.clone(), oauth_error_label.clone());
                    move |message: String| {
                        finish_ui();
                        oauth_error_label.set_label(&message);
                        oauth_error_box.set_visible(true);
                    }
                };

                let hint = email.text().trim().to_string();
                let hint = if hint.contains('@') {
                    hint
                } else {
                    String::new()
                };
                let (w, dialog, oauth_waiting) = (w.clone(), dialog.clone(), oauth_waiting.clone());
                let finish_cancel = {
                    let (signing_in_oauth, oauth_buttons, oauth_waiting, update_save_button) = (
                        signing_in_oauth.clone(),
                        oauth_buttons.clone(),
                        oauth_waiting.clone(),
                        update_save_button.clone(),
                    );
                    move || {
                        signing_in_oauth.set(false);
                        update_save_button();
                        oauth_waiting.set_visible(false);
                        for (_, btn) in &oauth_buttons {
                            btn.set_sensitive(offers_oauth);
                        }
                    }
                };
                glib::spawn_future_local(async move {
                    let signed_in = w.browser_sign_in(provider.id, &hint, &Value::Null).await;
                    let profile = match signed_in {
                        Ok(Some(profile)) => profile,
                        Ok(None) => return finish_cancel(),
                        Err(err) => return failed(err),
                    };
                    if dialog.parent().is_none() {
                        return;
                    }
                    oauth_waiting.set_label(t("accounts.oauth.finishingSignIn"));
                    let address = profile["email"].as_str().unwrap_or_default().to_string();
                    if w.has_account(&address) {
                        return failed(t("accounts.alreadyAdded").into());
                    }
                    let id = account_id(&address);
                    match w.connect_signed_in(provider.id, &profile, &id).await {
                        Ok(()) => w.account_added(&dialog, &address),
                        Err(err) => failed(because(t("mobile.status.addAccountFailed"), &err)),
                    }
                });
            })
        };

        for (provider, btn) in &oauth_buttons {
            let (provider, start_oauth) = (*provider, start_oauth.clone());
            btn.connect_clicked(move |_| start_oauth(provider));
        }

        // "Sign in with Google/Outlook" button inside IMAP/SMTP sign-in hint card.
        {
            let (sign_in_hint_provider, active_mail_provider, sync_view, start_oauth) = (
                sign_in_hint_provider.clone(),
                active_mail_provider.clone(),
                sync_view.clone(),
                start_oauth.clone(),
            );
            sign_in_hint_btn.connect_clicked(move |_| {
                let Some(provider_id) = *sign_in_hint_provider.borrow() else {
                    return;
                };
                let Some(provider) = PROVIDERS.iter().find(|p| p.id == provider_id) else {
                    return;
                };
                active_mail_provider.set(MailProvider::OAuth);
                sync_view();
                start_oauth(provider);
            });
        }

        // ── IMAP/SMTP Autodiscovery ──────────────────────────────────────────
        let discovery_gen = Rc::new(Cell::new(0u64));
        let found_for = Rc::new(RefCell::new(String::new()));
        let discover: Rc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = ()>>>> = {
            let w = self.clone();
            let (
                email,
                username,
                username_touched,
                username_syncing,
                imap,
                smtp,
                discover_row,
                discover_spinner,
                discover_label,
                app_pw_box,
                app_pw_text,
                app_pw_link,
                sign_in_hint_box,
                sign_in_hint_text,
                sign_in_hint_btn,
                sign_in_hint_provider,
                set_adv_open,
                discovery_gen,
                found_for,
            ) = (
                email.clone(),
                username.clone(),
                username_touched.clone(),
                username_syncing.clone(),
                imap.clone(),
                smtp.clone(),
                discover_row.clone(),
                discover_spinner.clone(),
                discover_label.clone(),
                app_pw_box.clone(),
                app_pw_text.clone(),
                app_pw_link.clone(),
                sign_in_hint_box.clone(),
                sign_in_hint_text.clone(),
                sign_in_hint_btn.clone(),
                sign_in_hint_provider.clone(),
                set_adv_open.clone(),
                discovery_gen.clone(),
                found_for.clone(),
            );
            Rc::new(move || {
                let address = email.text().trim().to_string();
                let (
                    w,
                    email,
                    username,
                    username_touched,
                    username_syncing,
                    imap,
                    smtp,
                    discover_row,
                    discover_spinner,
                    discover_label,
                    app_pw_box,
                    app_pw_text,
                    app_pw_link,
                    sign_in_hint_box,
                    sign_in_hint_text,
                    sign_in_hint_btn,
                    sign_in_hint_provider,
                    set_adv_open,
                    discovery_gen,
                    found_for,
                ) = (
                    w.clone(),
                    email.clone(),
                    username.clone(),
                    username_touched.clone(),
                    username_syncing.clone(),
                    imap.clone(),
                    smtp.clone(),
                    discover_row.clone(),
                    discover_spinner.clone(),
                    discover_label.clone(),
                    app_pw_box.clone(),
                    app_pw_text.clone(),
                    app_pw_link.clone(),
                    sign_in_hint_box.clone(),
                    sign_in_hint_text.clone(),
                    sign_in_hint_btn.clone(),
                    sign_in_hint_provider.clone(),
                    set_adv_open.clone(),
                    discovery_gen.clone(),
                    found_for.clone(),
                );
                Box::pin(async move {
                    if fixed_hosts
                        || (!address.is_empty()
                            && found_for.borrow().eq_ignore_ascii_case(&address))
                    {
                        return;
                    }
                    // What was found, or is still looked up, was for another
                    // address.
                    let generation = discovery_gen.get().wrapping_add(1);
                    discovery_gen.set(generation);
                    found_for.borrow_mut().clear();
                    imap.forget_discovery();
                    smtp.forget_discovery();
                    if !username_touched.get() {
                        username_syncing.set(true);
                        username.set_text("");
                        username_syncing.set(false);
                    }

                    app_pw_box.set_visible(false);
                    sign_in_hint_box.set_visible(false);
                    sign_in_hint_provider.replace(None);
                    if !address.contains('@') || address.ends_with('@') {
                        discover_row.set_visible(false);
                        return;
                    }
                    discover_row.set_visible(true);
                    discover_spinner.set_visible(true);
                    discover_label.remove_css_class("accent");
                    discover_label.remove_css_class("warning");
                    discover_label.add_css_class("dim-label");
                    discover_label.set_label(t("accounts.discovery.lookingUp"));

                    let found = w
                        .core
                        .call("account.autodiscover", json!({ "email": address }))
                        .await;
                    if discovery_gen.get() != generation
                        || !email.text().trim().eq_ignore_ascii_case(&address)
                    {
                        return;
                    }
                    discover_spinner.set_visible(false);
                    let Ok(found) = found else {
                        discover_row.set_visible(false);
                        return;
                    };

                    imap.apply_discovery(
                        &found["imap_host"],
                        &found["imap_port"],
                        &found["imap_security"],
                    );
                    smtp.apply_discovery(
                        &found["smtp_host"],
                        &found["smtp_port"],
                        &found["smtp_security"],
                    );
                    if !username_touched.get() {
                        username_syncing.set(true);
                        username.set_text(found["username"].as_str().unwrap_or(&address));
                        username_syncing.set(false);
                    }

                    // Sign-in instead hint (Google / Outlook).
                    if offers_oauth
                        && let Some(sign_in) = found["sign_in"].as_str()
                        && let Some(provider) = PROVIDERS.iter().find(|p| p.id == sign_in)
                    {
                        sign_in_hint_provider.replace(Some(provider.id));
                        sign_in_hint_text.set_label(&tf(
                            "accounts.discovery.signInInstead",
                            &[("provider", &provider.button_name)],
                        ));
                        sign_in_hint_btn.set_label(&tf(
                            "accounts.oauth.signInWith",
                            &[("provider", &provider.button_name)],
                        ));
                        sign_in_hint_box.set_visible(true);
                    }

                    // App-password hint.
                    let app_password = &found["app_password_hint"];
                    if let Some(provider) = app_password["provider"].as_str() {
                        app_pw_text
                            .set_label(&tf("accounts.appPasswordHint", &[("provider", &provider)]));
                        let url = app_password["url"].as_str().unwrap_or_default();
                        if !url.is_empty() {
                            app_pw_link.set_uri(url);
                            app_pw_link.set_visible(true);
                        } else {
                            app_pw_link.set_visible(false);
                        }
                        app_pw_box.set_visible(true);
                    }

                    discover_label.remove_css_class("dim-label");
                    if found["source"].as_str() == Some("guess") {
                        set_adv_open(true);
                        discover_label.add_css_class("warning");
                        discover_label.set_label(t("mobile.status.settingsGuessed"));
                    } else {
                        discover_label.add_css_class("accent");
                        let provider_name = found["provider_name"].as_str().unwrap_or_default();
                        if provider_name.is_empty() {
                            discover_label.set_label(t("mobile.ios.settingsFound"));
                        } else {
                            discover_label.set_label(&tf(
                                "mobile.ios.settingsFoundForProvider",
                                &[("provider", &provider_name)],
                            ));
                        }
                    }
                    *found_for.borrow_mut() = address;
                })
            })
        };

        let focus = gtk::EventControllerFocus::new();
        {
            let (discover, saving) = (discover.clone(), saving.clone());
            focus.connect_leave(move |_| {
                // Saving looks it up itself, and waits for that one.
                if !saving.get() {
                    glib::spawn_future_local(discover());
                }
            });
        }
        email.add_controller(focus);
        {
            let discover = discover.clone();
            email.connect_entry_activated(move |_| {
                glib::spawn_future_local(discover());
            });
        }

        // Wire form change listeners for Save Account button & RSS feed settings visibility.
        {
            let update = update_save_button.clone();
            email.connect_changed(move |_| update());
        }
        {
            let update = update_save_button.clone();
            password.connect_changed(move |_| update());
        }
        {
            let save_btn = save_btn.clone();
            password.connect_entry_activated(move |_| {
                if save_btn.is_sensitive() {
                    save_btn.emit_clicked();
                }
            });
        }
        {
            let update = update_save_button.clone();
            rss_name.connect_changed(move |_| update());
        }
        {
            let (update, feed_settings_wrap) =
                (update_save_button.clone(), feed_settings_wrap.clone());
            rss_url.connect_changed(move |entry| {
                feed_settings_wrap.set_visible(!entry.text().trim().is_empty());
                update();
            });
        }
        {
            let save_btn = save_btn.clone();
            rss_url.connect_entry_activated(move |_| {
                if save_btn.is_sensitive() {
                    save_btn.emit_clicked();
                }
            });
        }

        // ── Save Account Action (IMAP/SMTP and RSS) ──────────────────────────
        {
            let w = self.clone();
            let (
                active_tab,
                saving,
                dialog,
                discover,
                email,
                password,
                sender_name,
                display_name,
                username,
                imap,
                smtp,
                set_adv_open,
                custom_error_box,
                custom_error_label,
                rss_name,
                rss_url,
                feed_allowlist,
                feed_blocklist,
                feed_offline,
                feed_retention,
                rss_error_box,
                rss_error_label,
                update_save_button,
            ) = (
                active_tab.clone(),
                saving.clone(),
                dialog.clone(),
                discover.clone(),
                email.clone(),
                password.clone(),
                sender_name.clone(),
                display_name.clone(),
                username.clone(),
                imap.clone(),
                smtp.clone(),
                set_adv_open.clone(),
                custom_error_box.clone(),
                custom_error_label.clone(),
                rss_name.clone(),
                rss_url.clone(),
                feed_allowlist.clone(),
                feed_blocklist.clone(),
                feed_offline.clone(),
                feed_retention.clone(),
                rss_error_box.clone(),
                rss_error_label.clone(),
                update_save_button.clone(),
            );
            save_btn.connect_clicked(move |save_btn| {
                if saving.get() {
                    return;
                }
                let tab = active_tab.get();
                if tab == TabKind::Mail {
                    let address = email.text().trim().to_string();
                    let id = account_id(&address);
                    if w.has_account(&address) {
                        custom_error_label.set_label(t("accounts.alreadyAdded"));
                        custom_error_box.set_visible(true);
                        return;
                    }
                    saving.set(true);
                    save_btn.set_label(t("contacts.notesSaving"));
                    update_save_button();
                    custom_error_box.set_visible(false);

                    let (
                        w,
                        dialog,
                        saving,
                        save_btn,
                        discover,
                        password,
                        sender_name,
                        display_name,
                        username,
                        imap,
                        smtp,
                        set_adv_open,
                        custom_error_box,
                        custom_error_label,
                        update_save_button,
                    ) = (
                        w.clone(),
                        dialog.clone(),
                        saving.clone(),
                        save_btn.clone(),
                        discover.clone(),
                        password.clone(),
                        sender_name.clone(),
                        display_name.clone(),
                        username.clone(),
                        imap.clone(),
                        smtp.clone(),
                        set_adv_open.clone(),
                        custom_error_box.clone(),
                        custom_error_label.clone(),
                        update_save_button.clone(),
                    );
                    glib::spawn_future_local(async move {
                        discover().await;
                        let (host, port, tls, starttls) = imap.settings();
                        let (smtp_host, smtp_port, smtp_tls, smtp_starttls) = smtp.settings();
                        let user = match username.text().trim() {
                            "" => address.clone(),
                            user => user.to_string(),
                        };
                        let sender = sender_name.text().trim().to_string();
                        let shown_name = match display_name.text().trim() {
                            "" => sender.clone(),
                            name => name.to_string(),
                        };
                        let connect = json!({
                            "id": id,
                            "host": host,
                            "port": port,
                            "user": user,
                            "password": password.text().to_string(),
                            "tls": tls,
                            "starttls": starttls,
                            "smtp_host": smtp_host,
                            "smtp_port": smtp_port,
                            "smtp_tls": smtp_tls,
                            "smtp_starttls": smtp_starttls,
                            "email": address,
                            "display_name": shown_name,
                            "sender_name": sender,
                            "provider": "custom",
                        });
                        let result = w.connect_account(connect).await;
                        saving.set(false);
                        save_btn.set_label(t("accounts.actions.saveAccount"));
                        update_save_button();
                        match result {
                            Ok(_) => w.account_added(&dialog, &address),
                            Err(err) => {
                                custom_error_label
                                    .set_label(&because(t("web.signIn.failed"), &err));
                                custom_error_box.set_visible(true);
                                set_adv_open(true);
                            }
                        }
                    });
                } else if tab == TabKind::Rss {
                    saving.set(true);
                    save_btn.set_label(t("contacts.notesSaving"));
                    update_save_button();
                    rss_error_box.set_visible(false);

                    let feed_url = normalize_feed_url(&rss_url.text()).unwrap_or_default();
                    let name = rss_name.text().trim().to_string();
                    let mut params = json!({
                        "feed_url": feed_url,
                        "display_name": name,
                    });
                    let fetch_full = feed_offline.is_active();
                    if !feed_url.is_empty() {
                        let retention_limit = (feed_retention.selected() as usize)
                            .checked_sub(1)
                            .and_then(|i| FEED_LIMITS.get(i).copied());
                        params["settings"] = json!({
                            "title_allowlist": feed_allowlist.text().trim(),
                            "title_blocklist": feed_blocklist.text().trim(),
                            "fetch_full_article": fetch_full,
                            "retention_limit": retention_limit,
                        });
                    }

                    let (
                        w,
                        dialog,
                        saving,
                        save_btn,
                        rss_error_box,
                        rss_error_label,
                        update_save_button,
                    ) = (
                        w.clone(),
                        dialog.clone(),
                        saving.clone(),
                        save_btn.clone(),
                        rss_error_box.clone(),
                        rss_error_label.clone(),
                        update_save_button.clone(),
                    );
                    glib::spawn_future_local(async move {
                        let result = w.core.call("account.addRss", params).await;
                        saving.set(false);
                        save_btn.set_label(t("accounts.actions.saveAccount"));
                        update_save_button();
                        match result {
                            Ok(added) => {
                                let account = &added["account"];
                                let id = str_of(account, "id");
                                let label = str_of(account, "display_name");
                                let sync = (!id.is_empty() && !feed_url.is_empty() && fetch_full)
                                    .then(|| json!({ "account_id": id }));
                                dialog.close();
                                if w.settings_open() {
                                    w.say_in_front(&tf(
                                        "mobile.status.accountAdded",
                                        &[("account", &label)],
                                    ));
                                } else {
                                    w.mailbox.replace(Mailbox::Account {
                                        id,
                                        name: label,
                                        feeds: true,
                                    });
                                    w.folder.replace(super::Shown::Role(&super::FOLDERS[0]));
                                    w.account_folders.replace(None);
                                    w.show_board(false);
                                }
                                w.clone().load_accounts();
                                // The full articles come with a check, which
                                // can take a while.
                                if let Some(params) = sync {
                                    let _ = w.core.call("mail.sync", params).await;
                                    w.clone().reload_quiet();
                                }
                            }
                            Err(err) => {
                                rss_error_label.set_label(&err);
                                rss_error_box.set_visible(true);
                            }
                        }
                    });
                }
            });
        }

        super::forms::submit_on_shortcut(&content, &save_btn);

        // Cancel & close cleanup.
        {
            let closing = dialog.downgrade();
            cancel_btn.connect_clicked(move |_| {
                if let Some(dialog) = closing.upgrade() {
                    dialog.close();
                }
            });
        }
        {
            let cancel_chat = cancel_chat.clone();
            dialog.connect_closed(move |_| {
                cancel_chat();
            });
        }

        // Initial render.
        sync_view();
        if initial_tab == TabKind::Chat {
            select_chat_service(initial_chat_service);
        }
        dialog.present(Some(&self.front()));
        if initial_tab == TabKind::Mail && initial_mail_provider == MailProvider::Custom {
            email.grab_focus();
        } else if initial_tab == TabKind::Rss {
            rss_url.grab_focus();
        }
    }
}

/// What people know the core's `provider` by, for those that sign in in the
/// browser.
pub fn provider_name(provider: &str) -> Option<&'static str> {
    PROVIDERS
        .iter()
        .find(|known| known.id == provider)
        .map(|known| known.name)
}

impl Window {
    /// Keep an account the browser just signed in to, as `id`.
    pub async fn connect_signed_in(
        &self,
        provider: &str,
        profile: &Value,
        id: &str,
    ) -> Result<(), String> {
        let address = profile["email"].as_str().unwrap_or_default();
        // Signing in again keeps the names it has.
        let known = self.account(id).unwrap_or_default();
        let named = |key: &str| match str_of(&known, key) {
            name if name.is_empty() => str_of(profile, "display_name"),
            name => name,
        };
        // Their photo, as the desktop app takes it; without one the initials
        // stand in. One it has already, maybe the user's own choice, stays:
        // the core keeps it when given none.
        let avatar_url = if str_of(&known, "avatar_url").is_empty() {
            self.profile_photo(provider, profile, id).await
        } else {
            String::new()
        };
        let expires_in = profile["expires_in"].as_i64().unwrap_or(3600);
        // Where its mail is, as the core knows it for the provider.
        let mut connect = self
            .core
            .call("oauth.mailbox", json!({ "provider": provider }))
            .await?;
        let account = json!({
            "id": id,
            "user": address,
            "password": "",
            "access_token": profile["access_token"],
            "refresh_token": profile["refresh_token"],
            "token_expires_at": glib::real_time() / 1_000_000 + expires_in,
            // Checked when mail is first fetched, as on desktop.
            "validate": false,
            "email": address,
            "display_name": named("display_name"),
            "sender_name": named("sender_name"),
            "avatar_url": avatar_url,
            "provider": provider,
        });
        if let (Some(connect), Some(account)) = (connect.as_object_mut(), account.as_object()) {
            connect.extend(account.clone());
        }
        self.connect_account(connect).await.map(|_| ())
    }

    /// The photo of who signed in, kept as the picture of account `id`. Empty
    /// when there is none.
    async fn profile_photo(&self, provider: &str, profile: &Value, id: &str) -> String {
        let photo = json!({
            "provider": provider,
            "access_token": profile["access_token"],
            "refresh_token": profile["refresh_token"],
        });
        match self.core.call("oauth.fetchPhoto", photo).await {
            Ok(photo) => base64::engine::general_purpose::STANDARD
                .decode(photo["data"].as_str().unwrap_or_default())
                .ok()
                .filter(|bytes| !bytes.is_empty() && bytes.len() <= 5 * 1024 * 1024)
                .and_then(|bytes| {
                    let ext = photo["ext"].as_str().unwrap_or("jpg");
                    self.core.profile.keep_avatar(id, &bytes, ext).ok()
                })
                .unwrap_or_default(),
            Err(err) => {
                eprintln!("meron-gnome: no profile photo: {err}");
                String::new()
            }
        }
    }

    /// Whether Meron already has an account for this address.
    fn has_account(&self, address: &str) -> bool {
        let id = account_id(address);
        self.accounts.borrow().iter().any(|account| {
            account["id"].as_str() == Some(&id)
                || account["email"].as_str().map(account_id).as_deref() == Some(id.as_str())
        })
    }

    fn account_added(self: &Rc<Self>, dialog: &adw::Dialog, address: &str) {
        dialog.close();
        self.say_in_front(&tf("mobile.status.accountAdded", &[("account", &address)]));
        self.clone().load_accounts();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_pick_their_usual_security() {
        assert_eq!(security(993, None), (true, false));
        assert_eq!(security(465, None), (true, false));
        assert_eq!(security(587, None), (false, true));
        assert_eq!(security(143, None), (false, true));
        assert_eq!(security(3143, None), (false, false));
    }

    #[test]
    fn found_settings_can_ask_for_starttls() {
        assert_eq!(security(2525, Some(2525)), (false, true));
        assert_eq!(security(2525, None), (true, false));
    }

    #[test]
    fn edited_port_drops_found_starttls() {
        assert_eq!(security(465, Some(587)), (true, false));
        assert_eq!(security(993, Some(143)), (true, false));
        assert_eq!(security(2525, Some(587)), (true, false));
    }

    #[test]
    fn mail_security_matches_port_defaults() {
        assert_eq!(MailSecurity::from_port(993), MailSecurity::Tls);
        assert_eq!(MailSecurity::from_port(465), MailSecurity::Tls);
        assert_eq!(MailSecurity::from_port(587), MailSecurity::StartTls);
        assert_eq!(MailSecurity::from_port(143), MailSecurity::StartTls);
        assert_eq!(MailSecurity::from_port(25), MailSecurity::StartTls);
        assert_eq!(MailSecurity::from_port(3143), MailSecurity::None);
        assert_eq!(MailSecurity::from_port(3587), MailSecurity::None);
    }

    #[test]
    fn rss_account_name_increments_when_taken() {
        assert_eq!(next_rss_account_name(&[]), "RSS feeds");
        assert_eq!(next_rss_account_name(&["RSS feeds".into()]), "RSS feeds 2");
        assert_eq!(
            next_rss_account_name(&["rss feeds".into(), "RSS feeds 2".into()]),
            "RSS feeds 3"
        );
    }

    #[test]
    fn feed_url_normalizes_missing_scheme() {
        assert_eq!(
            normalize_feed_url("example.com/rss"),
            Some("https://example.com/rss".into())
        );
        assert_eq!(
            normalize_feed_url("http://example.com/feed"),
            Some("http://example.com/feed".into())
        );
        assert_eq!(normalize_feed_url("   "), None);
        assert_eq!(normalize_feed_url("not a url"), None);
    }

    #[test]
    fn account_id_is_lowercase_address() {
        assert_eq!(account_id("  Ann@Example.COM "), "ann@example.com");
    }
}
