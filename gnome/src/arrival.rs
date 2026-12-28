//! How new mail is told: what the core's `mail.newMessages` event becomes on
//! screen, kept apart from GTK so it can be tested.

use super::i18n::{t, tf};
use super::mcp;
use super::reader::MailThread;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The action a mail notification opens its conversation with.
pub const SHOW_MAIL: &str = "show-mail";

/// What to show for a batch of arrivals.
#[derive(Debug, PartialEq)]
pub enum Alert {
    /// Muted account or quiet hours: the list still updates, nothing more.
    None,
    /// The window is in front: a toast says where the mail landed.
    Toast(String),
    /// The window is away: a desktop notification, one per account so a
    /// later batch replaces the one before.
    Notify {
        id: String,
        title: String,
        body: String,
        /// The newest arrival's conversation, or its feed, for a click.
        thread: Option<Value>,
    },
}

pub fn alert(detail: &Value, window_active: bool) -> Alert {
    // GLib takes no NUL inside a string, and mail may carry one.
    let text = |key: &str| {
        let text = detail[key].as_str().unwrap_or_default().replace('\0', "");
        text.trim().to_string()
    };
    let flag = |key: &str| detail[key].as_bool().unwrap_or(false);
    if flag("muted") || flag("quiet") {
        return Alert::None;
    }
    let count = count_of(detail);
    if window_active {
        let folder = match text("folderName") {
            name if name.is_empty() => t("folders.roles.inbox").to_string(),
            name => name,
        };
        return Alert::Toast(format!(
            "{}: {folder} (+{count})",
            t("mobile.android.newMailChannelName")
        ));
    }
    let from = match text("from") {
        from if from.is_empty() => t("notify.unknownSender").to_string(),
        from => from,
    };
    let subject = match text("subject") {
        subject if subject.is_empty() => t("threads.noSubject").to_string(),
        subject => subject,
    };
    let (title, body) = if count > 1 {
        (
            tf("notify.newMessageCount", &[("count", &count)]),
            format!("{from}: {subject}"),
        )
    } else {
        let preview = text("preview");
        let body = if preview.is_empty() {
            subject
        } else {
            format!("{subject}\n{preview}")
        };
        (from, body)
    };
    Alert::Notify {
        id: id_of(&text("account")),
        title,
        body,
        thread: thread(detail),
    }
}

/// The notifications of mail still shown, by what they are of: an account.
#[derive(Default)]
pub struct Told(RefCell<HashMap<String, Showing>>);

struct Showing {
    count: u64,
    /// Whether all it tells of came to the inbox, whose unread is known.
    inbox: bool,
    since: Instant,
}

/// Counts read as the mail came in may not have it yet.
const COUNTED: Duration = Duration::from_secs(5);

impl Told {
    /// `detail` with the mail a notification of the same account still tells
    /// of counted in: this one takes its place.
    pub fn with_earlier(&self, detail: &Value) -> Value {
        let mut all = detail.clone();
        let earlier = self.0.borrow();
        if let Some(showing) = earlier.get(detail["account"].as_str().unwrap_or_default()) {
            all["count"] = json!(count_of(detail) + showing.count);
        }
        all
    }

    /// `detail`, with the earlier counted in, is shown.
    pub fn shown(&self, detail: &Value) {
        let account = detail["account"].as_str().unwrap_or_default();
        let folder = detail["folder"].as_str().unwrap_or_default();
        let mut told = self.0.borrow_mut();
        let before = told.get(account).is_none_or(|showing| showing.inbox);
        let showing = Showing {
            count: count_of(detail),
            inbox: before && (folder.is_empty() || folder.eq_ignore_ascii_case("inbox")),
            since: Instant::now(),
        };
        told.insert(account.to_string(), showing);
    }

    /// The ids of all of them, which are taken away.
    pub fn take_all(&self) -> Vec<String> {
        self.0.take().into_keys().map(|of| id_of(&of)).collect()
    }

    /// The ids of those whose mail was all read since, with what is `unread`
    /// in each account's inbox.
    pub fn take_read(&self, unread: &Value) -> Vec<String> {
        let mut read = Vec::new();
        self.0.borrow_mut().retain(|account, showing| {
            let stays = !showing.inbox || unread[account] != 0 || showing.since.elapsed() < COUNTED;
            if !stays {
                read.push(id_of(account));
            }
            stays
        });
        read
    }
}

fn id_of(account: &str) -> String {
    format!("new-mail-{account}")
}

fn count_of(detail: &Value) -> u64 {
    detail["count"].as_u64().unwrap_or(1).max(1)
}

/// The conversation the newest arrival is in, as far as the event tells.
fn thread(detail: &Value) -> Option<Value> {
    let text = |key: &str| detail[key].as_str().unwrap_or_default().to_string();
    let (account, key) = (text("account"), text("threadKey"));
    if account.is_empty() || key.is_empty() {
        return None;
    }
    let thread_id = if mcp::is_feeds(&account) {
        format!("{account}#rss#{key}")
    } else {
        // The event says "inbox", the lists "INBOX".
        let folder = match text("folder") {
            name if name.is_empty() || name.eq_ignore_ascii_case("inbox") => "INBOX".into(),
            name => name,
        };
        let ids = MailThread {
            account: account.clone(),
            folder,
            key,
        };
        ids.thread_id()
    };
    // Shown by GTK, unlike the ids, so without a NUL.
    let shown = |key: &str| text(key).replace('\0', "");
    Some(json!({
        "thread_id": thread_id,
        "account_id": account,
        "from_name": shown("from"),
        "subject": shown("subject"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one() -> Value {
        json!({
            "account": "ann@x.com",
            "folder": "inbox",
            "folderName": "",
            "count": 1,
            "muted": false,
            "quiet": false,
            "from": "Bob",
            "subject": "Lunch?",
            "preview": "Noon at the usual place",
        })
    }

    #[test]
    fn muted_account_and_quiet_hours_stay_silent() {
        for key in ["muted", "quiet"] {
            let mut detail = one();
            detail[key] = json!(true);
            assert_eq!(alert(&detail, true), Alert::None, "{key}");
            assert_eq!(alert(&detail, false), Alert::None, "{key}");
        }
    }

    #[test]
    fn mail_not_looked_at_yet_is_added_up() {
        let told = Told::default();
        let mut detail = one();
        assert_eq!(told.with_earlier(&detail), detail);
        told.shown(&detail);
        detail["count"] = json!(2);
        let all = told.with_earlier(&detail);
        assert_eq!(all["count"], 3);
        told.shown(&all);
        // Counted too early to know of it.
        assert!(told.take_read(&json!({ "ann@x.com": 0 })).is_empty());
        assert_eq!(told.take_all(), ["new-mail-ann@x.com"]);
        assert_eq!(told.with_earlier(&detail)["count"], 2);
    }

    #[test]
    fn window_in_front_gets_a_toast_naming_the_folder() {
        assert_eq!(
            alert(&one(), true),
            Alert::Toast("New mail: Inbox (+1)".into())
        );
        let mut detail = one();
        detail["folder"] = json!("Work");
        detail["folderName"] = json!("Work");
        detail["count"] = json!(3);
        assert_eq!(
            alert(&detail, true),
            Alert::Toast("New mail: Work (+3)".into())
        );
    }

    #[test]
    fn one_message_notifies_with_sender_subject_and_preview() {
        assert_eq!(
            alert(&one(), false),
            Alert::Notify {
                id: "new-mail-ann@x.com".into(),
                title: "Bob".into(),
                body: "Lunch?\nNoon at the usual place".into(),
                thread: None,
            }
        );
    }

    #[test]
    fn several_messages_notify_with_count_and_newest() {
        let mut detail = one();
        detail["count"] = json!(4);
        assert_eq!(
            alert(&detail, false),
            Alert::Notify {
                id: "new-mail-ann@x.com".into(),
                title: "4 new messages".into(),
                body: "Bob: Lunch?".into(),
                thread: None,
            }
        );
    }

    #[test]
    fn a_click_opens_the_newest_arrivals_conversation() {
        let opened = |account: &str, folder: &str, key: &str| {
            let mut detail = one();
            detail["account"] = json!(account);
            detail["folder"] = json!(folder);
            detail["threadKey"] = json!(key);
            match alert(&detail, false) {
                Alert::Notify { thread, .. } => thread,
                other => panic!("expected a notification, not {other:?}"),
            }
        };
        let thread = opened("ann@x.com", "inbox", "fresh#Fresh").unwrap();
        assert_eq!(thread["thread_id"], "ann@x.com#INBOX#t.ZnJlc2gjRnJlc2g");
        assert_eq!(thread["subject"], "Lunch?");
        let thread = opened("ann@x.com", "Work", "a").unwrap();
        assert_eq!(thread["thread_id"], "ann@x.com#Work#t.YQ");
        let thread = opened("rss-1", "rss", "s1").unwrap();
        assert_eq!(thread["thread_id"], "rss-1#rss#s1");
        assert_eq!(opened("ann@x.com", "inbox", ""), None);
    }

    #[test]
    fn nul_characters_are_dropped() {
        let mut detail = one();
        detail["from"] = json!("Bo\u{0}b");
        detail["preview"] = json!("\u{0}");
        detail["threadKey"] = json!("a");
        let Alert::Notify {
            title,
            body,
            thread,
            ..
        } = alert(&detail, false)
        else {
            panic!("expected a notification");
        };
        assert_eq!(thread.unwrap()["from_name"], "Bob");
        assert_eq!((title.as_str(), body.as_str()), ("Bob", "Lunch?"));
    }

    #[test]
    fn missing_fields_get_stand_ins() {
        let detail = json!({ "account": "ann@x.com", "from": " ", "subject": "" });
        assert_eq!(
            alert(&detail, false),
            Alert::Notify {
                id: "new-mail-ann@x.com".into(),
                title: "unknown sender".into(),
                body: "(no subject)".into(),
                thread: None,
            }
        );
    }
}
