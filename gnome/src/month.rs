//! The full calendar's month: each week a row of days, with what is on drawn
//! over them in its calendar's colour, an event of several days as one bar
//! across them. Beside it, a small month to pick a day in and the calendars
//! to show, as in Meron.

use super::i18n::{date, t, tf};
use super::panels::{clock, date_of, first_of_month, on_day};
use super::{Window, label, str_of};
use crate::here::CALENDAR_VIEW;
use adw::prelude::*;
use chrono::{Datelike, Duration, Local, NaiveDate};
use gtk::glib;
use serde_json::{Value, json};
use std::cell::Cell;
use std::cmp::Reverse;
use std::rc::Rc;

/// Events a day shows, one above the other, before "+N more".
const LANES: usize = 3;

/// The rows of a week's grid: the day's number, the lanes, "+N more", and
/// what is left of its height.
const MORE_ROW: i32 = LANES as i32 + 1;
const REST_ROW: i32 = MORE_ROW + 1;

/// Something in the full calendar that takes the focus: which event it draws,
/// and on which day.
pub struct Chip {
    widget: gtk::Widget,
    event: Value,
    day: NaiveDate,
}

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

/// A day's number, marked if it is today or the day picked.
pub fn day_label(day: NaiveDate, picked: NaiveDate) -> gtk::Label {
    let number = gtk::Label::builder()
        .label(day.day().to_string())
        .halign(gtk::Align::Start)
        .css_classes(["month-day"])
        .build();
    if day == Local::now().date_naive() {
        number.add_css_class("today");
    } else if day == picked {
        number.add_css_class("picked");
    }
    number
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

/// Runs `run` with where `widget` is clicked, once for a double click. A
/// press that is dragged away before it is let go isn't one.
pub fn on_click(widget: &impl IsA<gtk::Widget>, run: impl Fn(f64, f64) + 'static) {
    let click = gtk::GestureClick::new();
    let pressed = Rc::new(Cell::new((0.0, 0.0)));
    let press = pressed.clone();
    click.connect_pressed(move |_, _, x, y| press.set((x, y)));
    click.connect_released(move |click, presses, x, y| {
        let (from_x, from_y) = pressed.get();
        let dragged = click.widget().is_none_or(|widget| {
            widget.drag_check_threshold(from_x as i32, from_y as i32, x as i32, y as i32)
        });
        if presses == 1 && !dragged {
            run(from_x, from_y);
        }
    });
    widget.add_controller(click);
}

impl Window {
    pub fn wire_month(self: &Rc<Self>) {
        self.scroll_month_while_dragging();
        let panels = &self.panels;
        panels
            .in_week
            .set(self.here.get(CALENDAR_VIEW) == json!("week"));
        let name = if panels.in_week.get() {
            "week"
        } else {
            "month"
        };
        panels.view.set_active_name(Some(name));
        let w = Rc::downgrade(self);
        panels.view.connect_active_name_notify(move |view| {
            let (Some(w), Some(name)) = (w.upgrade(), view.active_name()) else {
                return;
            };
            w.panels.in_week.set(name == "week");
            if let Err(err) = w.here.set(CALENDAR_VIEW, json!(name.as_str())) {
                eprintln!("meron-gnome: cannot save the calendar's view: {err}");
            }
            w.load_full_calendar();
        });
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

    /// Goes on to the next month or week, or back.
    pub fn turn_calendar(self: &Rc<Self>, by: i64) {
        if self.panels.in_week.get() {
            let day = date_of(&self.panels.full_mini.date());
            self.show_month_of(day + Duration::days(7 * by));
        } else {
            // The day before the month, or one in the next.
            let days = if by < 0 { -1 } else { 31 };
            self.show_month(first_of_month(self.full_month() + Duration::days(days)));
        }
    }

    /// Shows the month or week `day` is in, with the day picked.
    pub fn show_month_of(self: &Rc<Self>, day: NaiveDate) {
        pick_day(&self.panels.full_mini, &self.panels.full_today, day);
        // Not every change of the date is told of.
        self.load_full_calendar();
    }

    pub fn load_full_calendar(self: &Rc<Self>) {
        let w = self.clone();
        glib::spawn_future_local(async move { w.draw_full_calendar().await });
    }

    /// Reads and draws the full calendar.
    pub async fn draw_full_calendar(self: &Rc<Self>) {
        let month = self.full_month();
        let (title, previous, next) = if self.panels.in_week.get() {
            (
                self.full_week_title(),
                t("calendar.previousWeek"),
                t("calendar.nextWeek"),
            )
        } else {
            let title = date(month, "%B %Y");
            (title, t("calendar.previousMonth"), t("calendar.nextMonth"))
        };
        self.panels.full_title.set_label(&title);
        self.panels.previous.set_tooltip_text(Some(previous));
        self.panels.next.set_tooltip_text(Some(next));
        // The week the day picked is in is always among these.
        let start = month - Duration::days(month.weekday().num_days_from_monday() as i64);
        let items = self.calendar_items(start, start + Duration::days(42)).await;
        if self.full_month() != month {
            return;
        }
        // A drag ends where what is dragged goes away: drawn after it.
        if self.panels.carried.borrow().is_some() {
            self.panels.redraw.set(true);
            return;
        }
        self.list_calendars();
        let panels = &self.panels;
        panels.mark_days(&panels.full_mini, month, &items);
        let focused = self.leave_event();
        panels.chips.take();
        let in_week = panels.in_week.get();
        panels.month_box.set_visible(!in_week);
        panels.week.root.set_visible(in_week);
        if in_week {
            self.draw_week(&items);
        } else {
            let weeks = &panels.weeks;
            while let Some(child) = weeks.first_child() {
                weeks.remove(&child);
            }
            for week in 0..6 {
                let from = start + Duration::days(week * 7);
                weeks.append(&self.week_row(&items, from, Some(month)));
            }
        }
        if let Some((event, day)) = focused {
            self.return_to_event(&event, day);
        }
    }

    /// Takes the focus off the calendar's events before they are drawn anew.
    /// Left to itself it would go on to another as its own is taken away, and
    /// what is in view scroll there. Tells which it was on, and the day.
    fn leave_event(&self) -> Option<(Value, NaiveDate)> {
        let panels = &self.panels;
        // Drawn twice in a row, it hasn't returned there yet.
        let returning = panels.returning.take();
        let Some(focus) = gtk::prelude::GtkWindowExt::focus(&self.window) else {
            return returning;
        };
        if !focus.is_ancestor(&panels.month_box) && !focus.is_ancestor(&panels.week.root) {
            return None;
        }
        gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
        let chips = panels.chips.borrow();
        let chip = chips.iter().find(|chip| chip.widget == focus)?;
        Some((chip.event.clone(), chip.day))
    }

    /// Focuses an event drawn anew: on the day it was on, of several, unless
    /// it moved. The reader may have scrolled away from it since, and stays
    /// where they are.
    fn return_to_event(self: &Rc<Self>, event: &Value, day: NaiveDate) {
        let chips = self.panels.chips.borrow();
        let mut same = chips.iter().filter(|chip| chip.event == *event);
        let on_day = same.clone().find(|chip| chip.day == day);
        let Some(chip) = on_day.or_else(|| same.next()) else {
            return;
        };
        self.panels.returning.replace(Some((event.clone(), day)));
        let (w, widget) = (Rc::downgrade(self), chip.widget.downgrade());
        super::fold::after_layout(&self.panels.full, move || {
            let (Some(w), Some(widget)) = (w.upgrade(), widget.upgrade()) else {
                return;
            };
            // Gone elsewhere meanwhile.
            if gtk::prelude::GtkWindowExt::focus(&w.window).is_some() {
                return;
            }
            w.panels.returning.take();
            let viewport = widget
                .ancestor(gtk::Viewport::static_type())
                .and_downcast::<gtk::Viewport>();
            if let Some(viewport) = &viewport {
                viewport.set_scroll_to_focus(false);
            }
            widget.grab_focus();
            if let Some(viewport) = &viewport {
                viewport.set_scroll_to_focus(true);
            }
        });
    }

    /// Keeps which event `widget` draws on `day`, for the focus.
    pub fn keep_chip(&self, widget: &gtk::Button, item: &Value, day: NaiveDate) {
        self.panels.chips.borrow_mut().push(Chip {
            widget: widget.clone().upcast(),
            event: json!([item["source"], item["id"], item["occurrence"]]),
            day,
        });
    }

    /// The days from `start` with `items` over them: a week of `month`, or
    /// without one the whole-day events above the hours of a week.
    pub fn week_row(
        self: &Rc<Self>,
        items: &[Value],
        start: NaiveDate,
        month: Option<NaiveDate>,
    ) -> gtk::Grid {
        let row = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_spacing(3)
            .build();
        // Takes the height the events leave, so they stay at the top.
        let rest = gtk::Box::builder()
            .vexpand(month.is_some())
            .can_target(false)
            .build();
        row.attach(&rest, 0, REST_ROW, 1, 1);
        let (bars, more) = week_bars(items, start);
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
            let w = Rc::downgrade(self);
            on_click(&cell, move |_, _| {
                if let Some(w) = w.upgrade() {
                    if month.is_some() {
                        w.new_event(Some(day));
                    } else {
                        w.new_event_at(day, None);
                    }
                }
            });
            row.attach(&cell, column as i32, 0, 1, REST_ROW + 1);
            cells.push(cell.clone());

            if let Some(month) = month {
                let number = day_label(day, picked);
                number.set_hexpand(true);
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
            }

            let more = more[column];
            if more > 0 {
                // The rest are in the day's list, in the side panel.
                let button = gtk::Button::builder()
                    .child(&label(
                        &tf("common.moreCount", &[("count", &more)]),
                        &["caption", "dim-label"],
                    ))
                    .css_classes(["flat", "event-chip", "starts", "ends"])
                    .build();
                let w = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(w) = w.upgrade() {
                        w.show_day(day);
                    }
                });
                self.keep_chip(
                    &button,
                    &json!({ "source": "more", "id": day.to_string() }),
                    day,
                );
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
            self.keep_chip(&chip, bar.item, start + Duration::days(bar.first as i64));
            drawn.push((chip, bar.item.clone()));
        }
        self.carry_events(&row, start, drawn, cells);
        row
    }

    /// Gives what an event is drawn as its calendar's colour.
    pub fn color_chip(&self, chip: &gtk::Button, item: &Value) {
        if let Some(class) = self
            .color_of(item)
            .and_then(|color| super::calendars::color_class(&color))
        {
            chip.add_css_class(&class);
        }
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
            // Focused, one half in view scrolls: under a press, that would
            // drag it.
            .focus_on_click(false)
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
        self.color_chip(&chip, item);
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
