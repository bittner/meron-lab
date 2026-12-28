//! Accounts whose mail can't be fetched just now: said over the list, until
//! it can be again.

use super::i18n::{because, plain, t};
use super::{Mailbox, Window, str_of};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

pub struct Trouble {
    pub banner: adw::Banner,
    /// Why, by account, in the words it is said in.
    why: RefCell<BTreeMap<String, String>>,
}

impl Default for Trouble {
    fn default() -> Self {
        Trouble {
            banner: adw::Banner::builder()
                .button_label(t("connectivity.retry"))
                .action_name("win.sync")
                .use_markup(false)
                .build(),
            why: RefCell::default(),
        }
    }
}

/// The first account of `accounts` that is `shown` and in trouble, and why. One
/// that is paused, or gone, isn't waited for.
fn first<'a>(
    accounts: &'a [Value],
    why: &'a BTreeMap<String, String>,
    shown: impl Fn(&Value) -> bool,
) -> Option<(&'a Value, &'a str)> {
    accounts
        .iter()
        .filter(|account| account["paused"] != true)
        .filter(|account| shown(account))
        .find_map(|account| Some((account, why.get(&str_of(account, "id"))?.as_str())))
}

fn called(account: &Value) -> String {
    match str_of(account, "display_name") {
        name if name.is_empty() => str_of(account, "email"),
        name => name,
    }
}

impl Window {
    /// The core couldn't fetch the mail of an account.
    pub fn account_in_trouble(self: &Rc<Self>, detail: &Value) {
        let id = str_of(detail, "account");
        let message = plain(&str_of(detail, "message"));
        let before = self.trouble.why.borrow_mut().insert(id.clone(), message);
        self.show_trouble();
        // The board has no list to say it over: once is enough there.
        if before.is_none() && self.on_board() {
            let accounts = self.accounts.borrow();
            let why = self.trouble.why.borrow();
            if let Some((account, why)) = first(&accounts, &why, |one| one["id"] == *id) {
                self.say(&because(&called(account), &why));
            }
        }
    }

    /// Mail of an account came in, or there was none new.
    pub fn account_answered(&self, detail: &Value) {
        let known = self
            .trouble
            .why
            .borrow_mut()
            .remove(&str_of(detail, "account"));
        if known.is_some() {
            self.show_trouble();
        }
    }

    /// Say it over the list, where it shows mail of an account in trouble.
    pub fn show_trouble(&self) {
        let alone = matches!(&*self.mailbox.borrow(), Mailbox::Account { .. });
        let (accounts, why) = (self.accounts.borrow(), self.trouble.why.borrow());
        let banner = &self.trouble.banner;
        match first(&accounts, &why, |one| self.lists_mail_of(one)) {
            // One account shown is known by the list's title.
            Some((_, why)) if alone => banner.set_title(why),
            Some((account, why)) => banner.set_title(&because(&called(account), &why)),
            None => return banner.set_revealed(false),
        }
        banner.set_revealed(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_accounts_shown_and_not_paused_are_in_trouble() {
        let accounts = [
            json!({ "id": "a", "paused": true }),
            json!({ "id": "b" }),
            json!({ "id": "c" }),
        ];
        let why = BTreeMap::from([("a".into(), "x".into()), ("c".into(), "y".to_string())]);
        let only = |id: &'static str| move |one: &Value| one["id"] == id;
        assert_eq!(first(&accounts, &why, |_| true), Some((&accounts[2], "y")));
        assert_eq!(first(&accounts, &why, only("b")), None);
        assert_eq!(first(&accounts, &why, only("a")), None);
        assert_eq!(first(&[], &why, |_| true), None);
    }
}
