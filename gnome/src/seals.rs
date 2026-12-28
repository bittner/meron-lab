//! What a message's encryption and signature say: a mark in its header, with
//! who stands behind it, and a strip above its text when something needs
//! saying, as in Meron. Drawn by the app, never inside the message, so that
//! a message can't fake them.

use super::i18n::{plain, t, tf};
use super::keys::{copy_button, grouped};
use super::{Window, label, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::rc::Rc;

/// How far a message's mark can be trusted.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    Verified,
    Known,
    Unconfirmed,
    Danger,
}

impl Tone {
    fn class(self) -> &'static str {
        match self {
            Tone::Verified => "success",
            Tone::Known => "dim-label",
            Tone::Unconfirmed => "warning",
            Tone::Danger => "error",
        }
    }
}

/// The tone of a message's mark; none for ordinary mail.
fn tone(crypto: &Value) -> Option<Tone> {
    if crypto["encrypted"] != true && crypto["signed"] != true {
        return None;
    }
    let problem = crypto["problem"].as_str().unwrap_or_default();
    let danger = matches!(
        problem,
        "no_key"
            | "integrity"
            | "too_large"
            | "unreadable"
            | "invalid_signature"
            | "signer_mismatch"
            | "key_revoked"
            | "key_expired"
            | "redirected"
    );
    Some(if danger || crypto["verified_conflict"] == true {
        Tone::Danger
    } else if problem == "weak_key_binding" {
        Tone::Unconfirmed
    } else {
        match crypto["trust"].as_str() {
            Some("verified") => Tone::Verified,
            Some("known") => Tone::Known,
            _ => Tone::Unconfirmed,
        }
    })
}

/// Who stands behind a message, in a sentence.
fn trust(crypto: &Value, sender: &str) -> String {
    let is = |key: &str| crypto[key] == true;
    if is("own") {
        return t("crypto.trust.own").into();
    }
    match crypto["problem"].as_str().unwrap_or_default() {
        "invalid_signature" => {
            return t("crypto.trust.invalid").into();
        }
        "key_revoked" => return tf("crypto.trust.keyRevoked", &[("sender", &sender)]),
        "key_expired" => return tf("crypto.trust.keyExpired", &[("sender", &sender)]),
        "weak_key_binding" if !is("verified_conflict") => {
            return t("crypto.trust.weakKeyBinding").into();
        }
        "signer_mismatch" => return tf("crypto.trust.signerMismatch", &[("sender", &sender)]),
        "redirected" => {
            return t("crypto.trust.redirected").into();
        }
        _ => {}
    }
    if is("verified_conflict") {
        tf("crypto.trust.verifiedConflict", &[("sender", &sender)])
    } else if is("weak_hash") {
        t("crypto.trust.weakHash").into()
    } else if is("partial") && is("on_list") {
        t("crypto.trust.listChanged").into()
    } else if is("partial") {
        t("crypto.trust.partial").into()
    } else if crypto["trust"] == "verified" {
        tf("crypto.trust.verified", &[("sender", &sender)])
    } else if crypto["trust"] == "known" {
        tf("crypto.trust.known", &[("sender", &sender)])
    } else if !is("signed") {
        t("crypto.trust.unsigned").into()
    } else {
        t("crypto.trust.unknownKey").into()
    }
}

/// What goes in the strip above a message's text; the most important first.
#[derive(Debug, PartialEq)]
enum Strip {
    Problem(String),
    /// The sender's key changed; `true` when the user verified another.
    KeyChanged(bool),
    /// They shared a key: encryption could be turned on.
    Offer,
}

fn strip(crypto: &Value) -> Option<Strip> {
    let problem = crypto["problem"].as_str().unwrap_or_default();
    let changed = crypto["key_changed"] == true;
    let conflict = crypto["verified_conflict"] == true;
    // A weakly bound key must not hide that it changed.
    if problem == "weak_key_binding" && (changed || conflict) {
        return Some(Strip::KeyChanged(conflict));
    }
    if !problem.is_empty() {
        return Some(Strip::Problem(problem.to_string()));
    }
    if changed {
        return Some(Strip::KeyChanged(conflict));
    }
    (crypto["offer"] == true).then_some(Strip::Offer)
}

fn problem_text(problem: &str, sender: &str) -> String {
    match problem {
        "inline_in_html" => t("crypto.problem.inline_in_html").into(),
        "integrity" => t("crypto.problem.integrity").into(),
        "invalid_signature" => t("crypto.problem.invalid_signature").into(),
        "no_key" => t("crypto.problem.no_key").into(),
        "partly_encrypted" => t("crypto.problem.partly_encrypted").into(),
        "signer_mismatch" => tf("crypto.problem.signer_mismatch", &[("sender", &sender)]),
        "weak_key_binding" => t("crypto.problem.weak_key_binding").into(),
        "redirected" => t("crypto.problem.redirected").into(),
        "too_large" => t("crypto.problem.too_large").into(),
        "key_revoked" => tf("crypto.problem.key_revoked", &[("sender", &sender)]),
        "key_expired" => tf("crypto.problem.key_expired", &[("sender", &sender)]),
        _ => t("crypto.problem.unreadable").into(),
    }
}

fn sender_of(message: &Value) -> String {
    match str_of(message, "from_name") {
        name if name.trim().is_empty() => str_of(message, "from_addr"),
        name => name,
    }
}

impl Window {
    /// The mark in a message's header.
    pub fn seal(self: &Rc<Self>, message: &Value) -> Option<gtk::MenuButton> {
        let crypto = &message["crypto"];
        let tone = tone(crypto)?;
        let sender = sender_of(message);
        let encrypted = crypto["encrypted"] == true;
        let what = if encrypted {
            t("crypto.badge.encrypted")
        } else {
            t("crypto.badge.signed")
        };
        let who = trust(crypto, &sender);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.add_css_class("seal-details");
        content.append(&label(what, &["heading"]));
        let line = label(&who, &[]);
        line.set_wrap(true);
        line.set_max_width_chars(36);
        line.set_ellipsize(gtk::pango::EllipsizeMode::None);
        content.append(&line);
        let signer = str_of(crypto, "signer");
        let key = if signer.is_empty() {
            str_of(crypto, "issuer")
        } else {
            signer.clone()
        };
        let popover = gtk::Popover::builder().child(&content).build();
        if !key.is_empty() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let print = label(&grouped(&key), &["caption", "monospace", "dim-label"]);
            print.set_wrap(true);
            print.set_max_width_chars(30);
            print.set_ellipsize(gtk::pango::EllipsizeMode::None);
            row.append(&print);
            row.append(&copy_button(
                &grouped(&key),
                t("crypto.account.copyFingerprint"),
            ));
            content.append(&row);
        }
        if !signer.is_empty()
            && crypto["signer_stored"] == true
            && crypto["trust"] == "known"
            && crypto["own"] != true
        {
            let verify = gtk::Button::builder()
                .label(t("crypto.verifyKey"))
                .halign(gtk::Align::Start)
                .build();
            let (w, closing) = (Rc::downgrade(self), popover.downgrade());
            let (addr, account) = (str_of(message, "from_addr"), str_of(message, "account_id"));
            verify.connect_clicked(move |_| {
                if let Some(popover) = closing.upgrade() {
                    popover.popdown();
                }
                if let Some(w) = w.upgrade() {
                    w.verify_key(&addr, &sender, &signer, &account);
                }
            });
            content.append(&verify);
        }
        let says = format!("{what}. {who}");
        let button = gtk::MenuButton::builder()
            .icon_name(if encrypted {
                "channel-secure-symbolic"
            } else {
                "application-certificate-symbolic"
            })
            .tooltip_text(&says)
            .popover(&popover)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "seal", tone.class()])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&says)]);
        Some(button)
    }

    /// The strip above a message's text.
    pub fn seal_strip(self: &Rc<Self>, message: &Value) -> Option<gtk::Box> {
        let crypto = &message["crypto"];
        let strip = strip(crypto)?;
        let (sender, addr) = (sender_of(message), str_of(message, "from_addr"));
        let account = str_of(message, "account_id");
        let signer = str_of(crypto, "signer");
        let line = gtk::Box::new(gtk::Orientation::Vertical, 6);
        line.add_css_class("seal-strip");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let button = |title: &str, run: Box<dyn Fn(Rc<Window>)>| {
            let button = gtk::Button::with_label(title);
            let w = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(w) = w.upgrade() {
                    run(w);
                }
            });
            buttons.append(&button);
        };
        let turn_on = |title: &str| {
            let account = account.clone();
            button(title, Box::new(move |w| w.set_up_encryption(&account)));
        };
        let (text, danger) = match &strip {
            Strip::Problem(problem) => {
                if problem == "no_key" {
                    turn_on(t("crypto.useExistingKey"));
                }
                let mild = matches!(problem.as_str(), "inline_in_html" | "weak_key_binding");
                (problem_text(problem, &sender), !mild)
            }
            Strip::KeyChanged(conflict) => {
                if !signer.is_empty() && crypto["signer_stored"] == true {
                    let (addr, sender, account) = (addr.clone(), sender.clone(), account.clone());
                    button(
                        t("crypto.verifyNewKey"),
                        Box::new(move |w| w.verify_key(&addr, &sender, &signer, &account)),
                    );
                }
                let text = if *conflict {
                    tf("crypto.keyChangedVerified", &[("sender", &sender)])
                } else {
                    tf("crypto.keyChanged", &[("sender", &sender)])
                };
                (text, *conflict)
            }
            Strip::Offer => {
                turn_on(t("crypto.turnOn"));
                for (title, about) in [
                    (t("crypto.notNow"), addr.clone()),
                    (t("crypto.dontAskAgain"), "*".into()),
                ] {
                    let account = account.clone();
                    button(title, Box::new(move |w| w.dismiss_offer(&account, &about)));
                }
                (
                    tf(
                        "crypto.offer",
                        &[("sender", &sender), ("account", &account)],
                    ),
                    false,
                )
            }
        };
        line.add_css_class(if danger { "danger" } else { "calm" });
        let said = label(&text, &["caption"]);
        said.set_wrap(true);
        said.set_ellipsize(gtk::pango::EllipsizeMode::None);
        line.append(&said);
        if buttons.first_child().is_some() {
            line.append(&buttons);
        }
        Some(line)
    }

    fn dismiss_offer(self: &Rc<Self>, account: &str, about: &str) {
        let (w, params) = (self.clone(), json!({ "account": account, "addr": about }));
        glib::spawn_future_local(async move {
            match w.core.call("pgp.offer.dismiss", params).await {
                Ok(_) => w.keys_changed(),
                Err(err) => w.say(&plain(&err)),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_mail_has_no_mark() {
        assert_eq!(tone(&Value::Null), None);
        assert_eq!(tone(&json!({ "encrypted": false, "signed": false })), None);
    }

    #[test]
    fn a_problem_outweighs_a_trusted_key() {
        let mut crypto = json!({ "signed": true, "trust": "verified" });
        assert_eq!(tone(&crypto), Some(Tone::Verified));
        crypto["verified_conflict"] = json!(true);
        assert_eq!(tone(&crypto), Some(Tone::Danger));
        crypto["verified_conflict"] = json!(false);
        crypto["problem"] = json!("weak_key_binding");
        assert_eq!(tone(&crypto), Some(Tone::Unconfirmed));
        crypto["problem"] = json!("invalid_signature");
        assert_eq!(tone(&crypto), Some(Tone::Danger));
        assert!(trust(&crypto, "Ann").contains("doesn't match"));
    }

    #[test]
    fn an_unsigned_message_names_nobody() {
        let crypto = json!({ "encrypted": true, "signed": false, "trust": "unconfirmed" });
        assert_eq!(tone(&crypto), Some(Tone::Unconfirmed));
        assert!(trust(&crypto, "Ann").starts_with("Not signed"));
    }

    #[test]
    fn a_weak_key_doesnt_hide_that_it_changed() {
        let crypto = json!({ "problem": "weak_key_binding", "verified_conflict": true });
        assert_eq!(strip(&crypto), Some(Strip::KeyChanged(true)));
        assert_eq!(strip(&json!({ "offer": true })), Some(Strip::Offer));
        assert_eq!(strip(&json!({ "encrypted": true })), None);
    }
}
