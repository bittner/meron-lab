//! Connecting mail accounts: the services that sign in in the browser, the
//! servers of the others and how they are secured, and an account's picture.

use super::i18n::t;
use super::{Window, str_of};
use adw::prelude::*;
use base64::Engine as _;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::Cell;

/// Transport security for IMAP or SMTP, matching Meron's `MailSecurity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailSecurity {
    Tls,
    StartTls,
    None,
}

impl MailSecurity {
    pub(super) fn from_port(port: u16) -> Self {
        match port {
            25 | 143 | 587 => Self::StartTls,
            3143 | 3587 => Self::None,
            _ => Self::Tls,
        }
    }

    pub(super) fn from_str(value: &str) -> Option<Self> {
        match value {
            "tls" => Some(Self::Tls),
            "starttls" => Some(Self::StartTls),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    pub(super) fn to_index(self) -> u32 {
        match self {
            Self::Tls => 0,
            Self::StartTls => 1,
            Self::None => 2,
        }
    }

    pub(super) fn from_index(index: u32) -> Self {
        match index {
            1 => Self::StartTls,
            2 => Self::None,
            _ => Self::Tls,
        }
    }

    pub(super) fn flags(self) -> (bool, bool) {
        match self {
            Self::Tls => (true, false),
            Self::StartTls => (false, true),
            Self::None => (false, false),
        }
    }
}

/// A provider whose accounts sign in in the browser: the core's name for
/// it, the one people know it by, and the button label / icon resource.
pub(super) struct Provider {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) button_name: &'static str,
    pub(super) icon_resource: &'static str,
}

pub(super) static PROVIDERS: [Provider; 2] = [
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
pub(super) fn account_id(email: &str) -> String {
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

/// A chat service's own mark, from Simple Icons (CC0) as in Meron.
pub fn service_icon(service: &str) -> &'static str {
    match service {
        "telegram" => "meron-telegram",
        "signal" => "meron-signal",
        "matrix" => "meron-matrix",
        _ => "user-available-symbolic",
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
    pub(super) fn has_account(&self, address: &str) -> bool {
        let id = account_id(address);
        self.accounts.borrow().iter().any(|account| {
            account["id"].as_str() == Some(&id)
                || account["email"].as_str().map(account_id).as_deref() == Some(id.as_str())
        })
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
    fn account_id_is_lowercase_address() {
        assert_eq!(account_id("  Ann@Example.COM "), "ann@example.com");
    }
}
