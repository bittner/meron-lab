//! The full calendar's month: each week a row of days, with what is on drawn
//! over them in its calendar's colour, an event of several days as one bar
//! across them. Beside it, a small month to pick a day in and the calendars
//! to show, as in Meron.

use super::panels::{clock, date_of, first_of_month, on_day};
use super::{Window, label, str_of};
use adw::prelude::*;
use chrono::{Datelike, Duration, Local, NaiveDate};
use gtk::glib;
use serde_json::Value;
use std::cell::Cell;
use std::cmp::Reverse;
use std::rc::Rc;

/// Events a day shows, one above the other, before "+N more".
const LANES: usize = 3;

/// The rows of a week's grid: the day's number, the lanes, "+N more", and
/// what is left of its height.
const MORE_ROW: i32 = LANES as i32 + 1;
const REST_ROW: i32 = MORE_ROW + 1;

/// Where an event, or a part of it, goes in a week: the days it covers there,
/// from 0 to 6, and how far down it is.
#[derive(Debug, PartialEq)]
struct Bar<'a> {
    item: &'a Value,
    first: usize,
    last: usize,
    lane: usize,
}

fn all_day(item: &Value) -> bool {
    item["all_day"] == true
}

/// Lays out what is on in the week from `start`, the longer events above the
/// shorter, and counts what each day has no lane left for. An event keeps to
/// one lane while it can, and is split where that lane is taken.
fn week_bars(items: &[Value], start: NaiveDate) -> (Vec<Bar<'_>>, [usize; 7]) {
    let mut spans: Vec<(&Value, usize, usize)> = items
        .iter()
        .filter_map(|item| {
            let on = |day: &usize| on_day(item, start + Duration::days(*day as i64));
            let first = (0..7).find(on)?;
            let last = (0..7).rev().find(on)?;
            Some((item, first, last))
        })
        .collect();
    spans.sort_by_key(|(item, first, last)| {
        (
            *first,
            Reverse(last - first),
            !all_day(item),
            item["start"].as_i64(),
        )
    });
    let mut bars = Vec::new();
    let mut more = [0; 7];
    let mut taken = [[false; 7]; LANES];
    for (item, first, last) in spans {
        let mut day = first;
        while day <= last {
            // The lane free the longest from here, the upper of equals.
            let (lane, days) = taken
                .iter()
                .map(|lane| lane[day..=last].iter().take_while(|taken| !**taken).count())
                .enumerate()
                .max_by_key(|(lane, days)| (*days, Reverse(*lane)))
                .unwrap_or_default();
            if days == 0 {
                more[day] += 1;
                day += 1;
                continue;
            }
            taken[lane][day..day + days].fill(true);
            bars.push(Bar {
                item,
                first: day,
                last: day + days - 1,
                lane,
            });
            day += days;
        }
    }
    (bars, more)
}

/// Whether today is the day picked in a small month.
pub fn is_today(mini: &gtk::Calendar) -> bool {
    date_of(&mini.date()) == Local::now().date_naive()
}

/// Picks `day` in a small month, and notes in `today` whether it is today.
/// The month doesn't tell of a day picked with the same number in another.
pub fn pick_day(mini: &gtk::Calendar, today: &Cell<bool>, day: NaiveDate) {
    if let Ok(date) =
        glib::DateTime::from_local(day.year(), day.month() as i32, day.day() as i32, 0, 0, 0.0)
    {
        mini.select_day(&date);
    }
    today.set(is_today(mini));
}

impl Window {
    pub fn wire_month(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            if window.is_active()
                && let Some(w) = w.upgrade()
            {
                w.follow_today();
            }
        });
        // Nor is it left behind in a window that stays in use past midnight.
        let w = Rc::downgrade(self);
        glib::timeout_add_seconds_local(60, move || {
            let Some(w) = w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            w.follow_today();
            glib::ControlFlow::Continue
        });
        for signal in [
            "day-selected",
            "next-month",
            "prev-month",
            "next-year",
            "prev-year",
        ] {
            let w = Rc::downgrade(self);
            self.panels
                .full_mini
                .connect_local(signal, false, move |_| {
                    if let Some(w) = w.upgrade() {
                        let panels = &w.panels;
                        panels.full_today.set(is_today(&panels.full_mini));
                        if w.on_calendar() {
                            w.load_full_calendar();
                        }
                    }
                    None
                });
        }
    }

    /// Moves a small month left on what was today when picked on to today, in
    /// an app that ran past midnight. Done as the day changes, not as an event
    /// is made, so that a new one goes on the day in view.
    pub fn follow_today(self: &Rc<Self>) {
        let (panels, today) = (&self.panels, Local::now().date_naive());
        if panels.mini_today.get() && !is_today(&panels.mini) {
            pick_day(&panels.mini, &panels.mini_today, today);
            if self.panel() == "calendar" {
                self.clone().load_calendar_panel();
            }
        }
        if panels.full_today.get() && !is_today(&panels.full_mini) {
            pick_day(&panels.full_mini, &panels.full_today, today);
            if self.on_calendar() {
                self.load_full_calendar();
            }
        }
    }

    /// The first day of the month the full calendar shows.
    pub fn full_month(&self) -> NaiveDate {
        first_of_month(date_of(&self.panels.full_mini.date()))
    }

    /// Shows `month` in full, with today picked if it is in it.
    pub fn show_month(self: &Rc<Self>, month: NaiveDate) {
        let today = Local::now().date_naive();
        self.show_month_of(if first_of_month(today) == month {
            today
        } else {
            month
        });
    }

    /// Shows the month `day` is in, with the day picked.
    pub fn show_month_of(self: &Rc<Self>, day: NaiveDate) {
        pick_day(&self.panels.full_mini, &self.panels.full_today, day);
        // Not every change of the date is told of.
        self.load_full_calendar();
    }

    pub fn load_full_calendar(self: &Rc<Self>) {
        let month = self.full_month();
        let title = month.format("%B %Y").to_string();
        self.panels.full_title.set_title(&title);
        let start = month - Duration::days(month.weekday().num_days_from_monday() as i64);
        let w = self.clone();
        glib::spawn_future_local(async move {
            let items = w.calendar_items(start, start + Duration::days(42)).await;
            if w.full_month() != month {
                return;
            }
            // A drag ends where what is dragged goes away: drawn after it.
            if w.panels.carried.borrow().is_some() {
                w.panels.redraw.set(true);
                return;
            }
            w.list_calendars();
            w.panels.mark_days(&w.panels.full_mini, month, &items);
            let weeks = &w.panels.weeks;
            while let Some(child) = weeks.first_child() {
                weeks.remove(&child);
            }
            for week in 0..6 {
                weeks.append(&w.week_row(&items, start + Duration::days(week * 7), month));
            }
        });
    }

    fn week_row(self: &Rc<Self>, items: &[Value], start: NaiveDate, month: NaiveDate) -> gtk::Grid {
        let row = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_spacing(3)
            .build();
        // Takes the height the events leave, so they stay at the top.
        let rest = gtk::Box::builder().vexpand(true).can_target(false).build();
        row.attach(&rest, 0, REST_ROW, 1, 1);
        let (bars, more) = week_bars(items, start);
        let today = Local::now().date_naive();
        let picked = date_of(&self.panels.full_mini.date());
        let mut cells = Vec::new();
        for column in 0..7 {
            let day = start + Duration::days(column as i64);
            // The day lies under its number and events, so that a click
            // beside them starts an event on it.
            let cell = gtk::Box::builder()
                .hexpand(true)
                .css_classes(["month-cell"])
                .build();
            let click = gtk::GestureClick::new();
            let w = Rc::downgrade(self);
            click.connect_released(move |_, _, _, _| {
                if let Some(w) = w.upgrade() {
                    w.new_event(Some(day));
                }
            });
            cell.add_controller(click);
            row.attach(&cell, column as i32, 0, 1, REST_ROW + 1);
            cells.push(cell.clone());

            let number = gtk::Label::builder()
                .label(day.day().to_string())
                .halign(gtk::Align::Start)
                .hexpand(true)
                .css_classes(["month-day"])
                .build();
            if day == today {
                number.add_css_class("today");
            } else if day == picked {
                number.add_css_class("picked");
            }
            if first_of_month(day) != month {
                cell.add_css_class("month-other");
                number.add_css_class("month-other-day");
            }
            let head = gtk::Box::builder()
                .can_target(false)
                .css_classes(["month-head"])
                .build();
            head.append(&number);
            if column == 0 && self.prefs.week_numbers() {
                head.append(&label(
                    &format!("W{}", day.iso_week().week()),
                    &["caption", "dim-label"],
                ));
            }
            row.attach(&head, column as i32, 0, 1, 1);

            let more = more[column];
            if more > 0 {
                // The rest are in the day's list, in the side panel.
                let button = gtk::Button::builder()
                    .child(&label(&format!("+{more} more"), &["caption", "dim-label"]))
                    .css_classes(["flat", "event-chip", "starts", "ends"])
                    .build();
                let w = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(w) = w.upgrade() {
                        w.show_day(day);
                    }
                });
                row.attach(&button, column as i32, MORE_ROW, 1, 1);
            }
        }
        let mut drawn = Vec::new();
        for bar in &bars {
            let before = on_day(bar.item, start + Duration::days(bar.first as i64 - 1));
            let after = on_day(bar.item, start + Duration::days(bar.last as i64 + 1));
            let chip = self.event_chip(bar, before, after);
            let days = (bar.last - bar.first + 1) as i32;
            row.attach(&chip, bar.first as i32, bar.lane as i32 + 1, days, 1);
            drawn.push((chip, bar.item.clone()));
        }
        self.carry_events(&row, start, drawn, cells);
        row
    }

    /// An event as the month shows it: a bar filled in its calendar's colour
    /// if it takes whole days or several, else a line with a dot in it.
    /// `before` and `after` are whether it goes on outside this bar.
    fn event_chip(self: &Rc<Self>, bar: &Bar, before: bool, after: bool) -> gtk::Button {
        let item = bar.item;
        let title = str_of(item, "title");
        let task = item["source"] == "task";
        let filled = !task && (all_day(item) || bar.first < bar.last || before || after);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        if !filled && !task {
            let dot = gtk::Label::builder()
                .label("●")
                .css_classes(["event-dot"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build();
            line.append(&dot);
        }
        let name = label(&title, &[]);
        if !all_day(item) && !before {
            // One label with the title, so that both give way in a narrow day.
            name.set_markup(&format!(
                "<span alpha=\"55%\">{}</span> {}",
                glib::markup_escape_text(&clock(item["start"].as_i64().unwrap_or(0))),
                glib::markup_escape_text(&title)
            ));
        }
        name.set_hexpand(true);
        line.append(&name);
        let chip = gtk::Button::builder()
            .child(&line)
            .css_classes(["flat", "event-chip"])
            .tooltip_text(&title)
            .build();
        for (class, on) in [
            ("filled", filled),
            ("task-chip", task),
            ("starts", !before),
            ("ends", !after),
        ] {
            if on {
                chip.add_css_class(class);
            }
        }
        if let Some(class) = self
            .color_of(item)
            .and_then(|color| super::calendars::color_class(&color))
        {
            chip.add_css_class(&class);
        }
        let (w, item) = (Rc::downgrade(self), item.clone());
        chip.connect_clicked(move |_| {
            if let Some(w) = w.upgrade() {
                w.open_calendar_item(&item);
            }
        });
        chip
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn whole_days(title: &str, from: NaiveDate, days: i64) -> Value {
        let start = from.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        json!({ "title": title, "all_day": true, "start": start, "end": start + days * 86_400 })
    }

    fn placed(items: &[Value], start: NaiveDate) -> Vec<(String, usize, usize, usize)> {
        week_bars(items, start)
            .0
            .iter()
            .map(|bar| (str_of(bar.item, "title"), bar.first, bar.last, bar.lane))
            .collect()
    }

    #[test]
    fn an_event_of_several_days_is_one_bar_a_week() {
        let monday = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let trip = [whole_days("Trip", monday + Duration::days(5), 4)];
        assert_eq!(placed(&trip, monday), [("Trip".into(), 5, 6, 0)]);
        let next = monday + Duration::days(7);
        assert_eq!(placed(&trip, next), [("Trip".into(), 0, 1, 0)]);
        assert!(placed(&trip, next + Duration::days(7)).is_empty());
    }

    #[test]
    fn events_on_the_same_days_go_in_lanes_of_their_own() {
        let monday = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let day = |offset| monday + Duration::days(offset);
        let items = [
            whole_days("Short", day(0), 1),
            whole_days("Long", day(0), 3),
            whole_days("Later", day(1), 1),
            whole_days("Last", day(3), 1),
        ];
        assert_eq!(
            placed(&items, monday),
            [
                ("Long".into(), 0, 2, 0),
                ("Short".into(), 0, 0, 1),
                ("Later".into(), 1, 1, 1),
                ("Last".into(), 3, 3, 0),
            ]
        );
    }

    #[test]
    fn a_crowded_day_hides_an_event_on_that_day_only() {
        let monday = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let day = |offset| monday + Duration::days(offset);
        let items = [
            whole_days("A", day(0), 2),
            whole_days("B", day(0), 2),
            whole_days("C", day(0), 2),
            whole_days("Trip", day(1), 6),
        ];
        assert_eq!(placed(&items, monday)[3], ("Trip".into(), 2, 6, 0));
        assert_eq!(week_bars(&items, monday).1, [0, 1, 0, 0, 0, 0, 0]);
    }
}
