//! Moving an event by dragging it, as in Meron: which ones can be, when one
//! dropped somewhere is, and saving that, for one date of a repeating event
//! or for all.

use super::events::{DAY, moment, only_this_date};
use super::i18n::{Msg, because, msg, t};
use super::when::local_of;
use super::{Window, str_of};
use adw::prelude::*;
use chrono::{
    Duration, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike,
};
use gtk::{gdk, glib};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How close to the edge of what is in view a drag scrolls on.
const SCROLL_EDGE: f64 = 24.0;
/// How far towards that edge it has to have gone.
const SCROLL_FROM: f64 = 8.0;
/// How far it scrolls in a second.
const SCROLL_SPEED: f64 = 300.0;

/// An event being dragged, and the day it was taken by.
#[derive(Clone)]
pub struct Carried {
    item: Value,
    from: NaiveDate,
    /// How far down what is in view of the month it was first seen.
    height: Cell<Option<f64>>,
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

/// The moment `at` stands for, of an event that was at `before`. In an hour
/// that comes twice as the clocks go back, it is the time around `before` is
/// by.
fn moment_near(at: NaiveDateTime, before: i64) -> i64 {
    let Some(offset) = Local
        .timestamp_opt(before, 0)
        .single()
        .map(|before| *before.offset())
    else {
        return moment(at);
    };
    match Local.from_local_datetime(&at) {
        LocalResult::Ambiguous(_, later) if *later.offset() == offset => later.timestamp(),
        _ => moment(at),
    }
}

/// When an event starts once moved by whole days: at the same time of day.
fn moved_days(item: &Value, days: i64) -> i64 {
    let start = item["start"].as_i64().unwrap_or(0);
    if days == 0 {
        start
    } else if item["all_day"] == true {
        start + days * DAY
    } else {
        moment_near(local_of(start) + Duration::days(days), start)
    }
}

/// How finely what is dragged against the hours snaps, in minutes.
const STEP: i64 = 15;

fn snapped(minutes: f64) -> i64 {
    (minutes / STEP as f64).round() as i64 * STEP
}

/// An event's times once moved by days and minutes against the hours, to a
/// quarter of an hour. It stays as long as it is. One taken on the day it
/// starts, `from`, starts on the day it is dropped on, however far it goes.
pub fn moved_by(item: &Value, from: NaiveDate, days: i64, minutes: f64) -> (i64, i64) {
    let start = item["start"].as_i64().unwrap_or(0);
    let length = item["end"].as_i64().unwrap_or(0).max(start) - start;
    let to = if snapped(minutes) == 0 {
        moved_days(item, days)
    } else {
        let at = local_of(start) + Duration::days(days);
        let was = i64::from(at.hour() * 60 + at.minute());
        let mut minute = snapped(was as f64 + minutes);
        if local_of(start).date() == from {
            minute = minute.clamp(0, latest_start(was));
        }
        let to = at.date().and_time(NaiveTime::MIN) + Duration::minutes(minute);
        moment_near(to, start)
    };
    (to, to + length)
}

/// The last minute of its day a start can be dragged to: midnight is the next
/// day's. One that `was` later stays there.
fn latest_start(was: i64) -> i64 {
    was.max(24 * 60 - STEP)
}

/// An end of an event, dragged to make it longer or shorter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    Start,
    End,
}

impl Edge {
    /// The minute of `day` this edge of an event is at. None if it isn't on
    /// that day.
    pub fn minute(self, item: &Value, day: NaiveDate) -> Option<i64> {
        let start = item["start"].as_i64().unwrap_or(0);
        let at = local_of(match self {
            Edge::Start => start,
            Edge::End => item["end"].as_i64().unwrap_or(0).max(start),
        });
        let minute = i64::from(at.hour() * 60 + at.minute());
        if at.date() == day {
            Some(minute)
        } else {
            // The end of a day is the midnight after it.
            let midnight = self == Edge::End && minute == 0 && at.date() == day + Duration::days(1);
            midnight.then_some(24 * 60)
        }
    }
}

/// An event's times once its `edge` on `day` is dragged by some minutes. The
/// edge stays on its day, and a step at least from the other, unless they
/// were closer already.
pub fn resized(item: &Value, day: NaiveDate, edge: Edge, minutes: f64) -> (i64, i64) {
    let start = item["start"].as_i64().unwrap_or(0);
    let end = item["end"].as_i64().unwrap_or(0).max(start);
    let Some(minute) = edge.minute(item, day) else {
        return (start, end);
    };
    if snapped(minutes) == 0 {
        return (start, end);
    }
    let latest = match edge {
        Edge::Start => latest_start(minute),
        Edge::End => 24 * 60,
    };
    let minute = snapped(minute as f64 + minutes).clamp(0, latest);
    let least = (end - start).min(STEP * 60);
    let dragged = match edge {
        Edge::Start => start,
        Edge::End => end,
    };
    let at = |minute| {
        let to = day.and_time(NaiveTime::MIN) + Duration::minutes(minute);
        moment_near(to, dragged)
    };
    match edge {
        Edge::Start => {
            let to = at(minute).min(end - least);
            (if to < at(0) { start } else { to }, end)
        }
        Edge::End => {
            let to = at(minute).max(start + least);
            (start, if to > at(24 * 60) { end } else { to })
        }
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

/// `item` as it is once `change` gave it other times.
fn moved_to(item: &Value, start: i64, end: i64, one: bool) -> Value {
    let mut moved = item.clone();
    moved["start"] = json!(start);
    moved["end"] = json!(end);
    // One date keeps the place it has in its series; a series moved as a whole
    // counts this one from where it is now.
    if !one && let Some(occurrence) = item["occurrence"].as_i64() {
        let by = start - item["start"].as_i64().unwrap_or(start);
        moved["occurrence"] = json!(occurrence + by);
    }
    moved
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

/// Shows which of a row's days, by its cell, an event would be dropped on.
fn mark(cells: &[impl IsA<gtk::Widget>], at: Option<usize>) {
    for (column, cell) in cells.iter().enumerate() {
        if Some(column) == at {
            cell.add_css_class("drop-here");
        } else {
            cell.remove_css_class("drop-here");
        }
    }
}

fn children(widget: &impl IsA<gtk::Widget>) -> impl Iterator<Item = gtk::Widget> {
    std::iter::successors(widget.first_child(), |child| child.next_sibling())
}

/// Calls `step` for each frame with how far to scroll in it, until it says
/// false.
pub fn scroll_steadily(
    scroller: &gtk::ScrolledWindow,
    step: impl Fn(&gtk::ScrolledWindow, f64) -> bool + 'static,
) {
    let last = Cell::new(None);
    scroller.add_tick_callback(move |scroller, clock| {
        let now = clock.frame_time();
        let passed = now - last.replace(Some(now)).unwrap_or(now);
        // No leap after a frame that took long.
        let seconds = passed.clamp(0, 50_000) as f64 / 1_000_000.0;
        if step(scroller, seconds * SCROLL_SPEED) {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

/// Which way a drag at the height `at` of what is in view, `page` tall,
/// scrolls: at its edge, once it has gone towards it from where it was taken.
fn scroll_way(from: f64, at: f64, page: f64) -> f64 {
    if at < SCROLL_EDGE && at < from - SCROLL_FROM {
        -1.0
    } else if at > page - SCROLL_EDGE && at > from + SCROLL_FROM {
        1.0
    } else {
        0.0
    }
}

pub fn scroll_along(scroller: &gtk::ScrolledWindow, from: f64, at: f64, by: f64) {
    let adjustment = scroller.vadjustment();
    let way = scroll_way(from, at, adjustment.page_size());
    if way != 0.0 {
        adjustment.set_value(adjustment.value() + way * by);
    }
}

impl Window {
    /// Whether an event is being dragged or saved. The calendar isn't redrawn
    /// under a drag, and one change is made at a time.
    pub fn is_moving_event(&self) -> bool {
        self.panels.carried.borrow().is_some() || self.panels.saving_move.get()
    }

    pub fn pick_up(&self, item: Value, from: NaiveDate) {
        self.panels.carried.replace(Some(Carried {
            item,
            from,
            height: Cell::default(),
        }));
    }

    /// The drag is over: draws what changed meanwhile.
    pub fn put_down(self: &Rc<Self>) {
        self.panels.carried.replace(None);
        if self.panels.redraw.replace(false) {
            self.calendar_changed();
        }
    }

    /// Scrolls the month on, in a window too low for it, while an event is
    /// dragged at its edge.
    pub fn scroll_month_while_dragging(self: &Rc<Self>) {
        let scroller = &self.panels.month_scroller;
        let at: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
        // Each time over the month has its own ticks.
        let ticking: Rc<RefCell<Rc<()>>> = Rc::default();
        let over = gtk::DropControllerMotion::new();
        let (w, seen) = (Rc::downgrade(self), at.clone());
        over.connect_enter(move |_, x, y| {
            let Some(w) = w.upgrade() else { return };
            seen.set(Some((x, y)));
            let alive = Rc::new(());
            let ticks = Rc::downgrade(&alive);
            ticking.replace(alive);
            let (weak, at) = (Rc::downgrade(&w), seen.clone());
            scroll_steadily(&w.panels.month_scroller, move |scroller, by| {
                let (Some(_), Some(w)) = (ticks.upgrade(), weak.upgrade()) else {
                    return false;
                };
                let carried = w.panels.carried.borrow();
                let (Some(carried), Some((x, y))) = (carried.as_ref(), at.get()) else {
                    // Dropped, or gone.
                    w.mark_in_month(None);
                    return false;
                };
                let from = carried.height.get().unwrap_or(y);
                carried.height.set(Some(from));
                scroll_along(scroller, from, y, by);
                // The weeks aren't told of a pointer they scroll under.
                w.mark_in_month(Some((x, y)));
                true
            });
        });
        let seen = at.clone();
        over.connect_motion(move |_, x, y| seen.set(Some((x, y))));
        over.connect_leave(move |_| at.set(None));
        scroller.add_controller(over);
    }

    /// Marks the day of the month at a point of what is in view, and no other.
    fn mark_in_month(&self, at: Option<(f64, f64)>) {
        let scroller = &self.panels.month_scroller;
        for row in children(&self.panels.weeks) {
            let column = at.and_then(|(x, y)| {
                let point = gtk::graphene::Point::new(x as f32, y as f32);
                let point = scroller.compute_point(&row, &point)?;
                let within = (0.0..row.height() as f32).contains(&point.y());
                within.then(|| column_at(&row, point.x().into(), 7))
            });
            let cells: Vec<gtk::Widget> = children(&row)
                .filter(|child| child.has_css_class("month-cell"))
                .collect();
            mark(&cells, column);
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
                height: Cell::default(),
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
            let Some(Carried { item, from, .. }) = w.panels.carried.take() else {
                return false;
            };
            let day = start + Duration::days(column_at(&row, x, 7) as i64);
            let to = moved_days(&item, (day - from).num_days());
            let length = item["end"].as_i64().unwrap_or(0) - item["start"].as_i64().unwrap_or(0);
            glib::spawn_future_local(async move {
                w.reschedule(&item, to, to + length, msg("calendar.scope.move"))
                    .await;
            });
            true
        });
        row.add_controller(target);
    }

    /// Gives an event new times, as asked by dragging it: `asked` is what
    /// a repeating one asks first. Whether it was saved.
    pub async fn reschedule(
        self: &Rc<Self>,
        item: &Value,
        start: i64,
        end: i64,
        asked: Msg,
    ) -> bool {
        if item["start"] == json!(start) && item["end"] == json!(end) {
            return false;
        }
        if self.panels.saving_move.replace(true) {
            return false;
        }
        let saved = match self.save_times(item, start, end, asked).await {
            Ok(None) => false,
            Ok(Some(one)) => {
                self.offer_times_back(item, start, end, one);
                true
            }
            Err(err) => {
                self.say(&because(t("calendar.saveFailed"), &err));
                false
            }
        };
        // None is dragged until the new times are drawn: one still at its old
        // times would be moved from there.
        if saved && self.on_calendar() {
            self.draw_full_calendar().await;
        } else if saved {
            self.calendar_changed();
        }
        self.panels.saving_move.set(false);
        saved
    }

    /// Say when an event is now, with a way back to when it was.
    fn offer_times_back(self: &Rc<Self>, item: &Value, start: i64, end: i64, one: bool) {
        let all_day = item["all_day"] == true;
        let now = super::events::span(start, end, all_day);
        let text = format!("{}: {now}", str_of(item, "title"));
        let (was_start, was_end) = (&item["start"], &item["end"]);
        let (Some(was_start), Some(was_end)) = (was_start.as_i64(), was_end.as_i64()) else {
            return;
        };
        let back = change(&moved_to(item, start, end, one), was_start, was_end, one);
        let w = Rc::downgrade(self);
        self.offer_undo(&self.toasts, &text, move || {
            let Some(w) = w.upgrade() else { return };
            let back = back.clone();
            glib::spawn_future_local(async move {
                if let Err(err) = w.core.call("calendar.update", back).await {
                    w.say(&because(t("notification.undoFailed"), &err));
                }
                if w.on_calendar() {
                    w.draw_full_calendar().await;
                } else {
                    w.calendar_changed();
                }
            });
        });
    }

    /// Whether only this date of a repeating event was given the new times;
    /// none when it was left as it is.
    async fn save_times(
        &self,
        item: &Value,
        start: i64,
        end: i64,
        asked: Msg,
    ) -> Result<Option<bool>, String> {
        // A date already moved on its own moves as itself: the series would
        // leave it behind.
        let alone = item["occurrence"].is_i64()
            && item["occurrence_changed"]
                .as_bool()
                .unwrap_or(item["start"] != item["occurrence"]);
        let one = if alone {
            true
        } else {
            match only_this_date(&self.window, item, asked).await {
                Some(one) => one,
                None => return Ok(None),
            }
        };
        self.core
            .call("calendar.update", change(item, start, end, one))
            .await?;
        Ok(Some(one))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unix(text: &str) -> i64 {
        moment(chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap())
    }

    #[test]
    fn scrolls_on_at_an_edge_gone_towards() {
        assert_eq!(scroll_way(200.0, 390.0, 400.0), 1.0);
        assert_eq!(scroll_way(200.0, 10.0, 400.0), -1.0);
        assert_eq!(scroll_way(200.0, 300.0, 400.0), 0.0);
        // Taken there, and moved sideways.
        assert_eq!(scroll_way(388.0, 390.0, 400.0), 0.0);
        assert_eq!(scroll_way(12.0, 10.0, 400.0), 0.0);
    }

    #[test]
    fn a_time_stays_in_its_pass_of_a_repeated_hour() {
        // Where the clocks go back, as with TZ=America/New_York.
        let first = unix("2026-01-01 00:00");
        for quarter in 0..365 * 24 * 4 {
            let at = first + quarter * 900;
            assert_eq!(moment_near(local_of(at), at), at);
            let day = local_of(at).date();
            let item = json!({ "start": at, "end": at + 3600 });
            // Within the hour, a quarter is a quarter.
            if local_of(at).minute() == 0 {
                let to = moved_by(&item, day, 0, 15.0);
                assert_eq!(to, (at + 900, at + 4500));
            }
        }
    }

    #[test]
    fn a_move_is_undone_from_where_it_led() {
        let item =
            json!({ "id": "e", "recurring": true, "occurrence": 100, "start": 100, "end": 200 });
        let series = change(&moved_to(&item, 150, 250, false), 100, 200, false);
        assert_eq!(
            (&series["start"], &series["end"]),
            (&json!(100), &json!(200))
        );
        assert_eq!(series["original"]["start"], 150);
        assert_eq!(series["original"]["occurrence_start"], 150);
        let one = change(&moved_to(&item, 150, 250, true), 100, 200, true);
        assert_eq!(
            (&one["start"], &one["recurrence_id"]),
            (&json!(100), &json!(100))
        );
    }

    #[test]
    fn a_start_stays_on_its_day() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let end = unix("2026-12-29 02:00");
        let night = json!({ "start": unix("2026-12-28 22:00"), "end": end });
        assert_eq!(
            resized(&night, day, Edge::Start, 300.0),
            (unix("2026-12-28 23:45"), end)
        );
        // One later than that isn't put back by pulling it down.
        let late = unix("2026-12-28 23:50");
        let item = json!({ "start": late, "end": end });
        assert_eq!(resized(&item, day, Edge::Start, 60.0), (late, end));
        assert_eq!(moved_by(&item, day, 0, 60.0), (late, end));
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
    fn a_move_against_the_hours_goes_by_quarters() {
        let item = json!({ "start": unix("2026-12-28 09:10"), "end": unix("2026-12-28 10:10") });
        let day = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let to = |days, minutes| moved_by(&item, day, days, minutes);
        assert_eq!(to(0, 5.0).0, unix("2026-12-28 09:10"));
        assert_eq!(to(2, -5.0).0, unix("2026-12-30 09:10"));
        assert_eq!(
            to(1, 62.0),
            (unix("2026-12-29 10:15"), unix("2026-12-29 11:15"))
        );
        // Past the ends of the day it stays on it.
        assert_eq!(to(0, -600.0).0, unix("2026-12-28 00:00"));
        assert_eq!(to(1, 1000.0).0, unix("2026-12-29 23:45"));
        // Taken by its second day, it starts wherever that leaves its first.
        let night = json!({ "start": unix("2026-12-28 22:00"), "end": unix("2026-12-29 02:00") });
        let second = day + Duration::days(1);
        assert_eq!(
            moved_by(&night, second, 0, 180.0).0,
            unix("2026-12-29 01:00")
        );
    }

    #[test]
    fn an_edge_stays_on_its_day_and_off_the_other() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let item = json!({ "start": unix("2026-12-28 09:00"), "end": unix("2026-12-28 10:00") });
        let (start, end) = (unix("2026-12-28 09:00"), unix("2026-12-28 10:00"));
        let to = |edge, minutes| resized(&item, day, edge, minutes);
        assert_eq!(to(Edge::End, 34.0), (start, unix("2026-12-28 10:30")));
        assert_eq!(to(Edge::End, -300.0), (start, unix("2026-12-28 09:15")));
        assert_eq!(to(Edge::End, 2000.0), (start, unix("2026-12-29 00:00")));
        assert_eq!(to(Edge::Start, -30.0), (unix("2026-12-28 08:30"), end));
        assert_eq!(to(Edge::Start, 300.0), (unix("2026-12-28 09:45"), end));
        assert_eq!(to(Edge::Start, 3.0), (start, end));
        // A short one gets no longer by being made shorter.
        let short = json!({ "start": start, "end": unix("2026-12-28 09:10") });
        for (edge, minutes) in [(Edge::Start, 15.0), (Edge::End, -15.0)] {
            let kept = (start, unix("2026-12-28 09:10"));
            assert_eq!(resized(&short, day, edge, minutes), kept);
        }
        // One over midnight has an edge on each day.
        let night = json!({ "start": unix("2026-12-28 22:00"), "end": unix("2026-12-29 02:00") });
        assert_eq!(Edge::Start.minute(&night, day), Some(22 * 60));
        assert_eq!(Edge::End.minute(&night, day), None);
        assert_eq!(Edge::End.minute(&night, day + Duration::days(1)), Some(120));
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
