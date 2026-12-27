//! Moving an event by dragging it, as in Meron: which ones can be, when one
//! dropped somewhere is, and saving that, for one date of a repeating event
//! or for all.

use super::events::{DAY, moment, only_this_date};
use super::when::local_of;
use super::{Window, str_of};
use adw::prelude::*;
use chrono::{Duration, NaiveDate};
use gtk::{gdk, glib};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

/// An event being dragged, and the day it was taken by.
#[derive(Clone)]
pub struct Carried {
    item: Value,
    from: NaiveDate,
}

/// An event drawn in a row of days, for `carry_events`.
pub type Drawn = (gtk::Button, Value);

/// Whether an event is the user's to move. An invitation's time is its
/// organizer's, and a task's day is set in its list.
pub fn can_move(item: &Value, calendars: &[Value]) -> bool {
    let id = str_of(item, "calendar");
    item["source"] == "event"
        && (id.is_empty()
            || calendars
                .iter()
                .any(|calendar| str_of(calendar, "id") == id && calendar["writable"] == true))
}

/// When an event starts once moved by whole days: at the same time of day.
fn moved_days(item: &Value, days: i64) -> i64 {
    let start = item["start"].as_i64().unwrap_or(0);
    if days == 0 {
        start
    } else if item["all_day"] == true {
        start + days * DAY
    } else {
        moment(local_of(start) + Duration::days(days))
    }
}

/// What the core is told to give an event new times: all of a repeating one,
/// or with `one` the date shown alone.
fn change(item: &Value, start: i64, end: i64, one: bool) -> Value {
    let mut original = json!({
        "title": item["title"],
        "notes": item["notes"],
        "location": item["location"],
        "all_day": item["all_day"],
        "repeat": str_of(item, "repeat"),
        "alerts": item["alerts"],
        "start": item["start"],
        "end": item["end"],
    });
    if !one && item["recurring"] == true {
        // Counted from where the rule puts this date.
        original["occurrence_start"] = match &item["occurrence"] {
            Value::Null => item["start"].clone(),
            occurrence => occurrence.clone(),
        };
    }
    let mut params = original.clone();
    params["event_id"] = item["id"].clone();
    params["start"] = json!(start);
    params["end"] = json!(end);
    if one {
        params["recurrence_id"] = item["occurrence"].clone();
    } else {
        params["original"] = original;
        // The rule moves along with the days.
        params["repeat_as_shown"] = json!(false);
    }
    params
}

/// Which of the `count` equal columns of `widget` is at `x`.
pub fn column_at(widget: &gtk::Widget, x: f64, count: usize) -> usize {
    let width = f64::from(widget.width().max(1));
    let column = ((x / width * count as f64).max(0.0) as usize).min(count - 1);
    if widget.direction() == gtk::TextDirection::Rtl {
        count - 1 - column
    } else {
        column
    }
}

impl Window {
    /// Whether an event is being dragged or saved. The calendar isn't redrawn
    /// under a drag, and one change is made at a time.
    pub fn is_moving_event(&self) -> bool {
        self.panels.carried.borrow().is_some() || self.panels.saving_move.get()
    }

    /// The drag is over: draws what changed meanwhile.
    fn put_down(self: &Rc<Self>) {
        self.panels.carried.replace(None);
        if self.panels.redraw.replace(false) {
            self.calendar_changed();
        }
    }

    /// Lets the events `drawn` in a row of days from `start` be dragged, and
    /// any be dropped on its days, whose `cells` show where it would go.
    pub fn carry_events(
        self: &Rc<Self>,
        row: &gtk::Grid,
        start: NaiveDate,
        drawn: Vec<Drawn>,
        cells: Vec<gtk::Box>,
    ) {
        // On the row, before the events see the press: a button keeps the
        // presses on it from a drag of its own.
        let source = gtk::DragSource::builder()
            .actions(gdk::DragAction::MOVE)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let taken: Rc<RefCell<Option<(gtk::Button, Carried)>>> = Rc::default();
        let (w, take) = (Rc::downgrade(self), taken.clone());
        source.connect_prepare(move |source, x, y| {
            let (w, row) = (w.upgrade()?, source.widget()?);
            let at = gtk::graphene::Point::new(x as f32, y as f32);
            let (chip, item) = drawn.iter().find(|(chip, _)| {
                chip.compute_bounds(&row)
                    .is_some_and(|bounds| bounds.contains_point(&at))
            })?;
            if w.is_moving_event() || !can_move(item, &w.panels.calendars.borrow()) {
                return None;
            }
            let carried = Carried {
                item: item.clone(),
                from: start + Duration::days(column_at(&row, x, 7) as i64),
            };
            take.replace(Some((chip.clone(), carried)));
            // Of this app alone: which event it is, the window knows.
            let held = glib::BoxedAnyObject::new(());
            Some(gdk::ContentProvider::for_value(&held.to_value()))
        });
        let (w, begun) = (Rc::downgrade(self), taken.clone());
        source.connect_drag_begin(move |source, _| {
            let (Some(w), Some((chip, carried))) = (w.upgrade(), begun.borrow().clone()) else {
                return;
            };
            // As it looks now, before it dims.
            let picture = gtk::WidgetPaintable::new(Some(&chip)).current_image();
            source.set_icon(Some(&picture), 12, 8);
            chip.add_css_class("dragging");
            w.panels.carried.replace(Some(carried));
        });
        let w = Rc::downgrade(self);
        source.connect_drag_end(move |_, _, _| {
            if let Some((chip, _)) = taken.take() {
                chip.remove_css_class("dragging");
            }
            if let Some(w) = w.upgrade() {
                w.put_down();
            }
        });
        row.add_controller(source);

        let target =
            gtk::DropTarget::new(glib::BoxedAnyObject::static_type(), gdk::DragAction::MOVE);
        let cells = Rc::new(cells);
        let mark = |cells: &[gtk::Box], at: Option<usize>| {
            for (column, cell) in cells.iter().enumerate() {
                if Some(column) == at {
                    cell.add_css_class("drop-here");
                } else {
                    cell.remove_css_class("drop-here");
                }
            }
        };
        let marked = cells.clone();
        let over = move |target: &gtk::DropTarget, x: f64, _: f64| {
            let Some(row) = target.widget() else {
                return gdk::DragAction::empty();
            };
            mark(&marked, Some(column_at(&row, x, 7)));
            gdk::DragAction::MOVE
        };
        target.connect_enter(over.clone());
        target.connect_motion(over);
        let marked = cells.clone();
        target.connect_leave(move |_| mark(&marked, None));
        let w = Rc::downgrade(self);
        target.connect_drop(move |target, _, x, _| {
            mark(&cells, None);
            let (Some(w), Some(row)) = (w.upgrade(), target.widget()) else {
                return false;
            };
            let Some(Carried { item, from }) = w.panels.carried.borrow().clone() else {
                return false;
            };
            let day = start + Duration::days(column_at(&row, x, 7) as i64);
            let to = moved_days(&item, (day - from).num_days());
            let length = item["end"].as_i64().unwrap_or(0) - item["start"].as_i64().unwrap_or(0);
            glib::spawn_future_local(async move {
                w.reschedule(&item, to, to + length, "Move").await;
            });
            true
        });
        row.add_controller(target);
    }

    /// Gives an event new times, as asked by dragging it: `action` is
    /// "Move" or "Change". Whether it was saved.
    pub async fn reschedule(
        self: &Rc<Self>,
        item: &Value,
        start: i64,
        end: i64,
        action: &str,
    ) -> bool {
        if item["start"] == json!(start) && item["end"] == json!(end) {
            return false;
        }
        if self.panels.saving_move.replace(true) {
            return false;
        }
        let saved = self.save_times(item, start, end, action).await;
        self.panels.saving_move.set(false);
        match saved {
            Ok(saved) => {
                if saved {
                    self.calendar_changed();
                }
                saved
            }
            Err(err) => {
                self.say(&format!("Couldn't change the event: {err}"));
                false
            }
        }
    }

    async fn save_times(
        &self,
        item: &Value,
        start: i64,
        end: i64,
        action: &str,
    ) -> Result<bool, String> {
        // A date already moved on its own moves as itself: the series would
        // leave it behind.
        let alone = item["occurrence"].is_i64()
            && item["occurrence_changed"]
                .as_bool()
                .unwrap_or(item["start"] != item["occurrence"]);
        let one = if alone {
            true
        } else {
            match only_this_date(&self.window, item, action).await {
                Some(one) => one,
                None => return Ok(false),
            }
        };
        self.core
            .call("calendar.update", change(item, start, end, one))
            .await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unix(text: &str) -> i64 {
        moment(chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap())
    }

    #[test]
    fn a_move_by_days_keeps_the_time() {
        let item = json!({ "start": unix("2026-03-06 09:10"), "all_day": false });
        assert_eq!(moved_days(&item, 30), unix("2026-04-05 09:10"));
        assert_eq!(moved_days(&item, -6), unix("2026-02-28 09:10"));
        let item = json!({ "start": 20_000 * DAY, "all_day": true });
        assert_eq!(moved_days(&item, 3), 20_003 * DAY);
    }

    #[test]
    fn only_ones_own_events_move() {
        let calendars = [
            json!({ "id": "a", "writable": true }),
            json!({ "id": "b", "writable": false }),
        ];
        let movable = |source: &str, calendar: &str| {
            can_move(
                &json!({ "source": source, "calendar": calendar }),
                &calendars,
            )
        };
        assert!(movable("event", ""));
        assert!(movable("event", "a"));
        assert!(!movable("event", "b"));
        assert!(!movable("event", "gone"));
        assert!(!movable("invite", ""));
        assert!(!movable("task", ""));
    }

    #[test]
    fn a_series_moves_from_where_its_rule_puts_the_date() {
        let item = json!({
            "id": "e", "title": "Standup", "recurring": true, "repeat": "daily",
            "start": 1000, "end": 1600, "occurrence": 900,
        });
        let all = change(&item, 2000, 2600, false);
        assert_eq!(all["occurrence_start"], 900);
        assert_eq!(all["original"]["occurrence_start"], 900);
        assert_eq!(all["original"]["start"], 1000);
        assert_eq!(all["start"], 2000);
        assert!(all["recurrence_id"].is_null());
        let one = change(&item, 2000, 2600, true);
        assert_eq!(one["recurrence_id"], 900);
        assert!(one["original"].is_null() && one["occurrence_start"].is_null());
    }
}
