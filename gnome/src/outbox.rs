//! Mail to go out later: when to send it, and the list of what waits, was
//! held up, or went out with a problem.

use super::compose::Draft;
use super::i18n::{Msg, because, date, msg, plain, t, tf};
use super::when::{When, local_of, next_slot, on_day, unix_of};
use super::{Window, ask, frame, label, long_date, scrolled, str_of};
use adw::prelude::*;
use chrono::{Datelike, Local, NaiveDateTime};
use gtk::glib;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const TIMING: Msg = msg("scheduled.timing");

/// The strip's button for scheduled mail, there while any is.
pub struct Outbox {
    pub button: gtk::Button,
    count: gtk::Label,
    /// The list, while it is open.
    list: RefCell<Option<(glib::WeakRef<adw::Dialog>, adw::PreferencesPage)>>,
    shown: RefCell<Vec<adw::PreferencesGroup>>,
}

impl Default for Outbox {
    fn default() -> Outbox {
        let icon = gtk::Image::from_icon_name("alarm-symbolic");
        icon.set_pixel_size(20);
        let tile = frame::tile(&icon);
        let count = frame::badge();
        tile.add_overlay(&count);
        let button = gtk::Button::builder()
            .child(&frame::rail_item(&tile))
            .css_classes(["rail-button"])
            .visible(false)
            .build();
        Outbox {
            button,
            count,
            list: RefCell::default(),
            shown: RefCell::default(),
        }
    }
}

/// The quick times to send at: tomorrow morning and afternoon, and Monday
/// morning unless tomorrow already is Monday.
pub fn presets(now: NaiveDateTime) -> Vec<(&'static str, NaiveDateTime)> {
    let today = now.date();
    let mut presets = vec![
        (t("scheduled.tomorrowMorning"), on_day(today, 1, 8)),
        (t("scheduled.tomorrowAfternoon"), on_day(today, 1, 13)),
    ];
    // A week on from a Monday itself.
    let to_monday = 7 - i64::from(today.weekday().num_days_from_monday());
    if to_monday != 1 {
        presets.push((t("scheduled.mondayMorning"), on_day(today, to_monday, 8)));
    }
    presets
}

/// Whether a message is stuck until the user does something.
fn needs_attention(item: &Value) -> bool {
    match item["status"].as_str().unwrap_or_default() {
        "queued" => item["retry_at"].as_i64().unwrap_or(0) > 0,
        "sending" | "cancelling" => false,
        _ => true,
    }
}

/// Where a message stands, in words.
fn status_line(item: &Value) -> String {
    let at = long_date(item["send_at"].as_i64().unwrap_or(0));
    match item["status"].as_str().unwrap_or_default() {
        "queued" if needs_attention(item) => t("scheduled.retrying").into(),
        "queued" => tf("scheduled.sendsAt", &[("time", &at)]),
        "sending" => t("scheduled.sending").into(),
        "failed" => t("compose.toast.sendFailed").into(),
        "uncertain" => t("scheduled.uncertain").into(),
        "partial" => t("scheduled.partial").into(),
        "cancelling" => t("scheduled.cancelling").into(),
        "cancelled" => t("scheduled.cancelled").into(),
        "orphaned" => t("scheduled.orphaned").into(),
        "unsaved" => t("scheduled.unsaved").into(),
        other => other.to_string(),
    }
}

/// What can be done with a message in the outbox.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    SendNow,
    Reschedule,
    /// Back to Drafts, without sending.
    Restore,
    /// Off the list: it went out, or can't.
    Dismiss,
    /// The same for one that never went out, so its text is lost.
    Discard,
}

impl Act {
    fn icon(self) -> &'static str {
        match self {
            Act::SendNow => "meron-send-symbolic",
            Act::Reschedule => "alarm-symbolic",
            Act::Restore => "edit-undo-symbolic",
            Act::Dismiss => "window-close-symbolic",
            Act::Discard => "user-trash-symbolic",
        }
    }

    fn method(self) -> &'static str {
        match self {
            Act::SendNow => "scheduled.sendNow",
            Act::Reschedule => "scheduled.reschedule",
            Act::Restore => "scheduled.cancel",
            Act::Dismiss | Act::Discard => "scheduled.dismiss",
        }
    }
}

fn acts(status: &str) -> &'static [Act] {
    match status {
        "queued" | "failed" => &[Act::SendNow, Act::Reschedule, Act::Restore],
        "uncertain" => &[Act::SendNow, Act::Reschedule, Act::Dismiss],
        "cancelled" => &[Act::Restore, Act::Discard],
        "partial" | "unsaved" => &[Act::Dismiss],
        "orphaned" => &[Act::Discard],
        _ => &[],
    }
}

/// Ask for a day and time to send at. None when canceled.
async fn pick_time(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    action: &str,
    from: Option<i64>,
) -> Option<i64> {
    ask_time(
        parent,
        (title, TIMING.t()),
        (t("scheduled.sendLater"), action),
        Vec::new(),
        from,
    )
    .await
}

/// Ask for a moment still to come, with `quick` ones to pick at once. `row`
/// names the day and time, and the button that takes them. None when canceled.
pub async fn ask_time(
    parent: &impl IsA<gtk::Widget>,
    (title, says): (&str, &str),
    (row, action): (&str, &str),
    quick: Vec<(&str, NaiveDateTime)>,
    from: Option<i64>,
) -> Option<i64> {
    let now = Local::now();
    let start = from
        .filter(|at| *at > now.timestamp())
        .map_or_else(|| next_slot(now.naive_local()), local_of);
    let when = When::new(row, start);
    let rows = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let ask = adw::AlertDialog::new(Some(title), Some(says));
    let at_once = Rc::new(Cell::new(None));
    for (name, at) in quick {
        let line = adw::ActionRow::builder()
            .title(name)
            .activatable(true)
            .build();
        let hint = date(at, "%a, %-d %b, %H:%M");
        line.add_suffix(&label(&hint, &["dim-label"]));
        let (asking, at_once) = (ask.downgrade(), at_once.clone());
        line.connect_activated(move |_| {
            at_once.set(unix_of(at));
            if let Some(ask) = asking.upgrade() {
                ask.close();
            }
        });
        rows.append(&line);
    }
    rows.append(when.row());
    ask.set_extra_child(Some(&rows));
    ask.add_responses(&[("cancel", t("buttons.cancel")), ("done", action)]);
    ask.set_response_appearance("done", adw::ResponseAppearance::Suggested);
    ask.set_default_response(Some("done"));
    ask.set_close_response("cancel");
    let (asking, picked) = (ask.downgrade(), when.clone());
    when.connect_changed(move || {
        if let Some(ask) = asking.upgrade() {
            let ahead = picked
                .get()
                .and_then(unix_of)
                .is_some_and(|at| at > Local::now().timestamp());
            ask.set_response_enabled("done", ahead);
        }
    });
    let done = ask.choose_future(Some(parent)).await == "done";
    // It keeps the row it hears from.
    when.connect_changed(|| {});
    at_once
        .get()
        .or_else(|| when.get().and_then(unix_of).filter(|_| done))
}

/// Whether a message can be left to go later: a server that does nothing on
/// its own can't send it.
pub fn can_send_later(w: &Window) -> bool {
    w.core.offers("scheduled.create")
}

/// The menu beside Send: `then` hears the moment picked.
pub fn send_later_button(w: &Rc<Window>, then: impl Fn(i64) + 'static) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    popover.set_child(Some(&send_times(w, &popover, then)));
    gtk::MenuButton::builder()
        .icon_name("alarm-symbolic")
        .tooltip_text(t("scheduled.sendLater"))
        .popover(&popover)
        .css_classes(["flat"])
        .visible(can_send_later(w))
        .build()
}

/// The times to send at, for `popover`, which holds them: `then` hears the
/// moment picked.
pub fn send_times(
    w: &Rc<Window>,
    popover: &gtk::Popover,
    then: impl Fn(i64) + 'static,
) -> gtk::Box {
    let then = Rc::new(then);
    let times = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let choices = times.downgrade();
    let w = Rc::downgrade(w);
    // The times are tomorrow's as of now, not as of when writing began.
    popover.connect_show(move |popover| {
        let Some(choices) = choices.upgrade() else {
            return;
        };
        while let Some(old) = choices.first_child() {
            choices.remove(&old);
        }
        let item = |name: &str, hint: &str| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 18);
            let name = label(name, &[]);
            name.set_hexpand(true);
            line.append(&name);
            line.append(&label(hint, &["dim-label"]));
            let item = gtk::Button::builder()
                .child(&line)
                .css_classes(["flat"])
                .build();
            let closing = popover.downgrade();
            item.connect_clicked(move |_| {
                if let Some(popover) = closing.upgrade() {
                    popover.popdown();
                }
            });
            choices.append(&item);
            item
        };
        for (name, at) in presets(Local::now().naive_local()) {
            let then = then.clone();
            item(name, &date(at, "%-d %b, %H:%M")).connect_clicked(move |_| {
                if let Some(at) = unix_of(at) {
                    then(at);
                }
            });
        }
        let (w, then) = (w.clone(), then.clone());
        item(t("scheduled.pickTime"), "").connect_clicked(move |_| {
            let Some(w) = w.upgrade() else { return };
            let then = then.clone();
            glib::spawn_future_local(async move {
                if let Some(at) = pick_time(
                    &w.front(),
                    t("scheduled.sendLater"),
                    t("scheduled.sendLater"),
                    None,
                )
                .await
                {
                    then(at);
                }
            });
        });
    });
    times
}

impl Window {
    pub fn wire_outbox(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.outbox.button.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.show_outbox();
            }
        });
    }

    // feature: compose.scheduled
    /// Leave `draft` with the core to send at `at`, files and all.
    pub async fn schedule(&self, draft: Draft, at: i64) -> Result<(), String> {
        let mut params = draft.send_params();
        params["account_id"] = json!(draft.account);
        params["id"] = json!(glib::uuid_string_random().as_str());
        params["send_at"] = json!(at);
        self.core.call("scheduled.create", params).await?;
        Ok(())
    }

    /// Whether to send a message that has no subject, now or `later`.
    pub async fn sure_without_subject(&self, later: bool) -> bool {
        let (title, action) = if later {
            (t("scheduled.noSubject"), t("scheduled.sendLater"))
        } else {
            (t("composer.noSubjectConfirm"), t("buttons.send"))
        };
        ask::confirm(&self.front(), title, "", action, false).await
    }

    /// Whether to send to what isn't a whole address: one server refuses the
    /// message for it, another only the address.
    pub async fn sure_of_recipients(&self, lists: &[&str]) -> bool {
        let wrong = crate::chips::incomplete(lists);
        wrong.is_empty()
            || ask::confirm(
                &self.front(),
                t("composer.invalidRecipient.title"),
                &tf(
                    "composer.invalidRecipient.message",
                    &[("addresses", &wrong.join(", "))],
                ),
                t("crypto.keyChange.sendAnyway"),
                false,
            )
            .await
    }

    /// Say that a scheduled message went out: it leaves the list on its own.
    pub fn scheduled_sent(self: &Rc<Self>, detail: &Value) {
        let to = str_of(detail, "to");
        self.say(&if to.trim().is_empty() {
            t("mobile.status.messageSent").to_string()
        } else {
            tf("scheduled.sent", &[("to", &to.trim())])
        });
        self.warn_undelivered(detail);
        self.outbox_changed();
        self.clone().reload_quiet();
    }

    /// Read again what waits to go out.
    pub fn outbox_changed(self: &Rc<Self>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let Ok(result) = w.core.call("scheduled.list", json!({})).await else {
                return;
            };
            let items = result["items"].as_array().cloned().unwrap_or_default();
            let stuck = items.iter().any(needs_attention);
            let outbox = &w.outbox;
            outbox.button.set_visible(!items.is_empty());
            outbox.button.set_tooltip_text(Some(if stuck {
                t("scheduled.attention")
            } else {
                t("scheduled.title")
            }));
            outbox.count.set_label(&if stuck {
                "!".to_string()
            } else {
                items.len().to_string()
            });
            w.fill_outbox(&items);
        });
    }

    fn show_outbox(self: &Rc<Self>) {
        let page = adw::PreferencesPage::new();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(&page));
        let dialog = adw::Dialog::builder()
            .title(t("scheduled.title"))
            .content_width(560)
            .content_height(520)
            .child(&view)
            .build();
        self.outbox.shown.take();
        self.outbox.list.replace(Some((dialog.downgrade(), page)));
        self.outbox_changed();
        dialog.present(Some(&self.window));
    }

    fn fill_outbox(self: &Rc<Self>, items: &[Value]) {
        let list = self.outbox.list.borrow();
        let Some((dialog, page)) = list.as_ref() else {
            return;
        };
        if dialog.upgrade().is_none() {
            return;
        }
        for old in self.outbox.shown.take() {
            page.remove(&old);
        }
        let group = adw::PreferencesGroup::builder()
            .description(if items.is_empty() {
                t("scheduled.empty")
            } else {
                TIMING.t()
            })
            .build();
        for item in items {
            group.add(&self.outbox_row(item));
        }
        page.add(&group);
        self.outbox.shown.borrow_mut().push(group);
    }

    fn outbox_row(self: &Rc<Self>, item: &Value) -> adw::ActionRow {
        let subject = str_of(item, "subject");
        let detail = str_of(item, "detail");
        let status = str_of(item, "status");
        let mut lines = vec![
            tf("chat.toRecipients", &[("recipients", &str_of(item, "to"))]),
            status_line(item),
        ];
        if status == "unsaved" {
            lines.push(t("scheduled.unsavedHint").into());
        }
        if !detail.is_empty() {
            lines.push(detail);
        }
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(if subject.is_empty() {
                t("threads.noSubject")
            } else {
                &subject
            })
            .subtitle(lines.join("\n"))
            .activatable(true)
            .build();
        if needs_attention(item) {
            row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        }
        let choices: Vec<ask::Choice> = acts(&status)
            .iter()
            .filter(|act| self.core.offers(act.method()))
            .map(|act| {
                let (w, item, act) = (Rc::downgrade(self), item.clone(), *act);
                let run: Rc<dyn Fn()> = Rc::new(move || {
                    if let Some(w) = w.upgrade() {
                        w.act_on_scheduled(&item, act);
                    }
                });
                let name = match act {
                    Act::SendNow => t("scheduled.sendNow"),
                    Act::Reschedule => t("scheduled.reschedule"),
                    Act::Restore if status == "cancelled" => t("scheduled.restoreDraft"),
                    Act::Restore => t("scheduled.cancelToDraft"),
                    Act::Dismiss => t("scheduled.dismiss"),
                    Act::Discard => t("scheduled.discardMessage"),
                };
                (act.icon(), name, run)
            })
            .collect();
        if !choices.is_empty() {
            row.add_suffix(&ask::menu(
                "view-more-symbolic",
                t("chat.moreActions"),
                choices,
            ));
        }
        let (w, item) = (Rc::downgrade(self), item.clone());
        row.connect_activated(move |_| {
            if let Some(w) = w.upgrade() {
                w.read_scheduled(&item);
            }
        });
        row
    }

    /// Show a message that waits, as it will go out.
    fn read_scheduled(self: &Rc<Self>, item: &Value) {
        let (w, id) = (self.clone(), str_of(item, "id"));
        glib::spawn_future_local(async move {
            let message = match w.core.call("scheduled.read", json!({ "id": id })).await {
                Ok(message) => message,
                Err(err) => {
                    return w.say_in_front(&because(t("mobile.status.openMessageFailed"), &err));
                }
            };
            let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
            content.add_css_class("scheduled-message");
            for (name, key) in [
                (t("composer.fields.from"), "from"),
                (t("composer.fields.to"), "to"),
                (t("composer.fields.cc"), "cc"),
                (t("composer.fields.bcc"), "bcc"),
            ] {
                let value = str_of(&message, key);
                if !value.is_empty() {
                    let line = label(&format!("{name}: {value}"), &["dim-label"]);
                    line.set_wrap(true);
                    content.append(&line);
                }
            }
            let files: Vec<String> = message["attachments"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|file| str_of(file, "filename"))
                .collect();
            if !files.is_empty() {
                let line = label(
                    &format!("{}: {}", t("chat.attachments"), files.join(", ")),
                    &["dim-label"],
                );
                line.set_wrap(true);
                content.append(&line);
            }
            let text = label(&str_of(&message, "body"), &[]);
            text.set_wrap(true);
            text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            text.set_ellipsize(gtk::pango::EllipsizeMode::None);
            text.set_selectable(true);
            text.set_margin_top(12);
            // Focused as the dialog opens, it would come up all selected.
            text.connect_map(|text| {
                let text = text.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(text) = text.upgrade() {
                        text.select_region(0, 0);
                    }
                });
            });
            content.append(&text);
            let view = adw::ToolbarView::new();
            view.add_top_bar(&adw::HeaderBar::new());
            view.set_content(Some(&scrolled(&content)));
            let subject = str_of(&message, "subject");
            adw::Dialog::builder()
                .title(if subject.is_empty() {
                    t("threads.noSubject")
                } else {
                    &subject
                })
                .content_width(560)
                .content_height(480)
                .child(&view)
                .build()
                .present(Some(&w.front()));
        });
    }

    fn act_on_scheduled(self: &Rc<Self>, item: &Value, act: Act) {
        let (w, item) = (self.clone(), item.clone());
        glib::spawn_future_local(async move {
            let front = w.front();
            // It may have gone out after all: sending again is the user's to
            // decide.
            let uncertain = item["status"] == "uncertain";
            let twice = t("scheduled.confirmDuplicate");
            let mut params = json!({ "id": item["id"] });
            if uncertain && matches!(act, Act::SendNow | Act::Reschedule) {
                if !ask::confirm(
                    &front,
                    t("scheduled.uncertain"),
                    twice,
                    t("scheduled.sendNow"),
                    true,
                )
                .await
                {
                    return;
                }
                params["confirm_uncertain"] = json!(true);
            }
            let (method, done) = match act {
                Act::SendNow => ("scheduled.sendNow", ""),
                Act::Reschedule => {
                    let from = item["send_at"].as_i64();
                    let Some(at) = pick_time(
                        &front,
                        t("scheduled.reschedule"),
                        t("scheduled.reschedule"),
                        from,
                    )
                    .await
                    else {
                        return;
                    };
                    params["send_at"] = json!(at);
                    ("scheduled.reschedule", t("scheduled.saved"))
                }
                Act::Restore => ("scheduled.cancel", t("scheduled.restored")),
                Act::Dismiss => {
                    let title = t("scheduled.dismiss");
                    let body = t("scheduled.onlyCopy");
                    if uncertain
                        && !ask::confirm(&front, title, body, t("sync.removeDevice.action"), true)
                            .await
                    {
                        return;
                    }
                    ("scheduled.dismiss", "")
                }
                Act::Discard => {
                    let title = t("scheduled.discardMessage");
                    let body = t("scheduled.confirmDiscard");
                    if !ask::confirm(&front, title, body, t("buttons.discard"), true).await {
                        return;
                    }
                    ("scheduled.dismiss", "")
                }
            };
            match w.core.call(method, params).await {
                Ok(_) if done.is_empty() => {}
                Ok(_) => w.say_in_front(done),
                Err(err) => w.say_in_front(&plain(&err)),
            }
            w.outbox_changed();
            if act == Act::Restore {
                w.reload_quiet();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(now: &str) -> Vec<String> {
        presets(NaiveDateTime::parse_from_str(now, "%Y-%m-%d %H:%M").unwrap())
            .iter()
            .map(|(name, at)| format!("{name} {}", at.format("%m-%d %H")))
            .collect()
    }

    #[test]
    fn monday_is_offered_unless_it_is_tomorrow() {
        // A Wednesday.
        assert_eq!(
            names("2026-03-04 15:00"),
            [
                "Tomorrow morning 03-05 08",
                "Tomorrow afternoon 03-05 13",
                "Monday morning 03-09 08"
            ]
        );
        // A Sunday, and a Monday.
        assert_eq!(names("2026-03-08 09:00").len(), 2);
        assert_eq!(names("2026-03-09 09:00")[2], "Monday morning 03-16 08");
    }

    #[test]
    fn says_what_is_stuck_and_what_helps() {
        let item = |status: &str, retry: i64| json!({ "status": status, "retry_at": retry });
        assert!(!needs_attention(&item("queued", 0)));
        assert!(needs_attention(&item("queued", 5)));
        assert!(!needs_attention(&item("sending", 0)));
        assert!(needs_attention(&item("failed", 0)));
        assert_eq!(status_line(&item("queued", 5)), "Waiting to retry");
        // Nothing crosses a send under way, and what went out isn't sent again.
        assert!(acts("sending").is_empty());
        assert!(!acts("partial").contains(&Act::SendNow));
    }
}
