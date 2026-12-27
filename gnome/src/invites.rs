//! The event a calendar invitation carries, above the message it came in:
//! what, when and where, with Accept, Maybe and Decline while it can be
//! answered, as in Meron.

use super::events::span;
use super::i18n::{Msg, because, msg, t, tf};
use super::{Window, label, str_of};
use adw::prelude::*;
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

const ANSWERS: [(&str, Msg, Msg); 3] = [
    ("accepted", msg("invite.accept"), msg("invite.youAccepted")),
    ("tentative", msg("invite.maybe"), msg("invite.youTentative")),
    ("declined", msg("invite.decline"), msg("invite.youDeclined")),
];

/// On a reply: who answered, and how. The user, on the copy in Sent.
fn reply_line(invite: &Value, outgoing: bool) -> Option<String> {
    if str_of(invite, "method") != "reply" {
        return None;
    }
    let attendee = invite["attendees"].get(0)?;
    let answer = str_of(attendee, "partstat");
    if outgoing {
        let (_, _, own) = ANSWERS.iter().find(|(known, ..)| *known == answer)?;
        return Some(own.to_string());
    }
    let name = match str_of(attendee, "name") {
        name if name.is_empty() => str_of(attendee, "addr"),
        name => name,
    };
    Some(match answer.as_str() {
        "accepted" => tf("invite.replyAccepted", &[("name", &name)]),
        "tentative" => tf("invite.replyTentative", &[("name", &name)]),
        "declined" => tf("invite.replyDeclined", &[("name", &name)]),
        _ => return None,
    })
}

impl Window {
    pub fn invite_card(self: &Rc<Self>, message: &Value) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("invite-card");
        let invite = Rc::new(RefCell::new(message["invite"].clone()));
        self.fill_invite(&card, message, &invite);
        card
    }

    fn fill_invite(self: &Rc<Self>, card: &gtk::Box, message: &Value, shared: &Rc<RefCell<Value>>) {
        while let Some(child) = card.first_child() {
            card.remove(&child);
        }
        let invite = shared.borrow().clone();
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&gtk::Image::from_icon_name("x-office-calendar-symbolic"));
        let summary = match str_of(&invite, "summary") {
            summary if summary.is_empty() => t("invite.untitled").to_string(),
            summary => summary,
        };
        let line = |text: &str, classes: &[&str]| {
            let line = label(text, classes);
            line.set_wrap(true);
            line.set_ellipsize(gtk::pango::EllipsizeMode::None);
            line.set_selectable(true);
            line
        };
        let title = line(&summary, &["heading"]);
        title.set_hexpand(true);
        head.append(&title);
        if invite["cancelled"] == true {
            head.append(&label(t("invite.cancelled"), &["caption-heading", "error"]));
        }
        card.append(&head);
        let mut when = span(
            invite["start"].as_i64().unwrap_or(0),
            invite["end"].as_i64().unwrap_or(0),
            invite["all_day"] == true,
        );
        if invite["recurring"] == true {
            when.push_str(&format!(" · {}", t("invite.recurring")));
        }
        card.append(&line(&when, &["caption"]));
        let location = str_of(&invite, "location");
        if !location.is_empty() {
            card.append(&line(&location, &["caption"]));
        }
        let organizer = match str_of(&invite["organizer"], "name") {
            name if name.is_empty() => str_of(&invite["organizer"], "addr"),
            name => name,
        };
        if !organizer.is_empty() {
            card.append(&line(
                &tf("invite.organizer", &[("name", &organizer)]),
                &["caption", "dim-label"],
            ));
        }
        if let Some(reply) = reply_line(&invite, message["outgoing"] == true) {
            card.append(&line(&reply, &["heading"]));
        }

        let filed = !str_of(&invite, "event_id").is_empty();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let add = |text: &str, classes: &[&str], method: &'static str, answer: &'static str| {
            let button = gtk::Button::builder()
                .label(text)
                .css_classes(
                    classes
                        .iter()
                        .map(|class| class.to_string())
                        .collect::<Vec<_>>(),
                )
                .build();
            let (w, card, message, shared, row) = (
                Rc::downgrade(self),
                card.downgrade(),
                message.clone(),
                shared.clone(),
                buttons.downgrade(),
            );
            button.connect_clicked(move |_| {
                let (Some(w), Some(card)) = (w.upgrade(), card.upgrade()) else {
                    return;
                };
                if let Some(buttons) = row.upgrade() {
                    buttons.set_sensitive(false);
                }
                let (message, shared) = (message.clone(), shared.clone());
                glib::spawn_future_local(async move {
                    w.act_on_invite(&message, &shared, method, answer).await;
                    w.fill_invite(&card, &message, &shared);
                });
            });
            buttons.append(&button);
        };
        if invite["cancelled"] == true && filed {
            add(
                t("calendar.removeFromCalendar"),
                &[],
                "invite.removeFromCalendar",
                "",
            );
        }
        if invite["can_respond"] == true {
            let given = str_of(&invite, "response");
            for (answer, name, own) in ANSWERS {
                if answer == given {
                    // Given: pressing it again would only send it again.
                    let shown = gtk::Button::builder()
                        .label(own.t())
                        .css_classes(["suggested-action"])
                        .can_target(false)
                        .focusable(false)
                        .build();
                    buttons.append(&shown);
                } else {
                    add(name.t(), &[], "invite.respond", answer);
                }
            }
            if !given.is_empty() && given != "declined" && !filed {
                add(
                    t("calendar.addToCalendar"),
                    &["flat"],
                    "invite.addToCalendar",
                    "",
                );
            }
        }
        if buttons.first_child().is_some() {
            card.append(&buttons);
        }
    }

    /// Answer an invitation, or put its event in the calendar or take it out.
    /// `shared` then says how it stands.
    async fn act_on_invite(
        self: &Rc<Self>,
        message: &Value,
        shared: &RefCell<Value>,
        method: &str,
        answer: &str,
    ) {
        let mut params = json!({
            "message": message["id"],
            "thread_id": message["thread_id"],
        });
        if !answer.is_empty() {
            params["response"] = json!(answer);
        }
        match self.core.call(method, params).await {
            Ok(done) => {
                let mut invite = shared.borrow_mut();
                invite["event_id"] = json!(str_of(&done, "event_id"));
                if !answer.is_empty() {
                    invite["response"] = json!(answer);
                }
                drop(invite);
                self.calendar_changed();
            }
            Err(err) if answer.is_empty() => {
                self.say(&because(
                    t("mobile.status.inviteCalendarUpdateFailed"),
                    &err,
                ));
            }
            Err(err) => self.say(&because(t("invite.respondFailed"), &err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_says_who_answered() {
        let reply = |partstat: &str| {
            json!({
                "method": "reply",
                "attendees": [{ "name": "", "addr": "bob@example.org", "partstat": partstat }],
            })
        };
        assert_eq!(
            reply_line(&reply("tentative"), false).as_deref(),
            Some("bob@example.org said maybe")
        );
        assert_eq!(
            reply_line(&reply("accepted"), true).as_deref(),
            Some("You accepted")
        );
        assert_eq!(reply_line(&reply("needs-action"), false), None);
        assert_eq!(reply_line(&json!({ "method": "request" }), false), None);
    }
}
