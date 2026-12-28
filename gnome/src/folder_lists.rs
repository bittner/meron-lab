//! The folders of accounts whose mail shows together. The core finds an
//! account's Sent or Junk in the list of folders it stored, which a new
//! account has none of until it is asked for.

use super::{Load, Window, is_feeds, str_of};
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Default)]
pub struct FolderLists {
    /// The accounts asked about since the app started.
    asked: RefCell<HashSet<String>>,
    /// Those of them with no folders stored, until their server answers.
    awaited: RefCell<HashSet<String>>,
}

/// Whether nothing but the inbox, which every account has, is known.
fn only_inbox(listed: &Value) -> bool {
    listed["folders"]
        .as_array()
        .is_none_or(|folders| folders.iter().all(|one| one["role"] == "inbox"))
}

impl Window {
    /// Read the folders of accounts new since the last time.
    pub fn read_folder_lists(self: &Rc<Self>) {
        let ids: Vec<String> = self
            .accounts
            .borrow()
            .iter()
            .filter(|one| !is_feeds(one) && one["id"] != "local" && one["paused"] != true)
            .map(|one| str_of(one, "id"))
            .collect();
        for id in ids {
            if !self.folder_lists.asked.borrow_mut().insert(id.clone()) {
                continue;
            }
            // Before it is asked: the answer may be told first.
            self.folder_lists.awaited.borrow_mut().insert(id.clone());
            let w = self.clone();
            glib::spawn_future_local(async move {
                let params = json!({ "account": id, "refresh": true });
                let listed = w.core.call("folders.list", params).await;
                // Asked again when the accounts are read next.
                if listed.is_err() {
                    w.folder_lists.asked.borrow_mut().remove(&id);
                }
                if !listed.is_ok_and(|listed| only_inbox(&listed)) {
                    let waited = w.folder_lists.awaited.borrow_mut().remove(&id);
                    // An empty list may have waited for this alone.
                    let loading = w.thread_stack.visible_child_name();
                    if waited && !w.on_board() && loading.as_deref() == Some("loading") {
                        w.load_threads(Load::Quiet);
                    }
                }
            });
        }
    }

    /// Whether folders other than the inbox may be missing from what shows
    /// the mail of several accounts.
    pub fn awaits_folders(&self) -> bool {
        let awaited = self.folder_lists.awaited.borrow();
        self.accounts.borrow().iter().any(|one| {
            one["paused"] != true && self.lists_mail_of(one) && awaited.contains(&str_of(one, "id"))
        })
    }

    /// An account's folders came, or can't: show what is in them.
    pub fn folders_answered(self: &Rc<Self>, detail: &Value) {
        let account = str_of(detail, "account");
        if !self.folder_lists.awaited.borrow_mut().remove(&account) {
            return;
        }
        if self.on_board() {
            self.clone().fetch_board();
        } else {
            self.clone().load_threads(Load::Fetch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_with_only_its_inbox_known_is_waited_for() {
        assert!(only_inbox(&json!({ "folders": [] })));
        assert!(only_inbox(&json!({ "folders": [{ "role": "inbox" }] })));
        let listed = json!({ "folders": [{ "role": "inbox" }, { "role": "junk" }] });
        assert!(!only_inbox(&listed));
    }
}
