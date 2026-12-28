//! What the computer's settings say of days and hours: which day a week
//! begins on, as GTK's own calendars have it, and whether the clock has 12
//! hours or 24.

use adw::prelude::*;
use chrono::{Datelike, Duration, NaiveDate, NaiveTime, Timelike};
use gtk::gio;
use std::sync::OnceLock;

/// The first day of a week, counted from Sunday.
fn first_weekday() -> i64 {
    // What it is shouldn't change what tests see.
    if cfg!(test) {
        return 1;
    }
    static FIRST: OnceLock<i64> = OnceLock::new();
    *FIRST.get_or_init(|| {
        // Of glibc, but not among what the libc crate names.
        const NL_TIME_WEEK_1STDAY: libc::nl_item = 0x20066;
        const NL_TIME_FIRST_WEEKDAY: libc::nl_item = 0x20068;
        // SAFETY: the first gives a number in place of a pointer, which is
        // only compared; the second, a string of one byte or more.
        let (origin, first) = unsafe {
            let first = libc::nl_langinfo(NL_TIME_FIRST_WEEKDAY);
            (
                libc::nl_langinfo(NL_TIME_WEEK_1STDAY) as usize as u32,
                if first.is_null() { 0 } else { *first },
            )
        };
        from_locale(origin, first as i64)
    })
}

/// By the day a locale counts a week's days from, as a date that was one, and
/// the first of them.
fn from_locale(origin: u32, first: i64) -> i64 {
    let origin = match origin {
        19_971_130 => 0,
        _ => 1,
    };
    (origin + first.max(1) - 1) % 7
}

/// The first day of the week `day` is in.
pub fn week_start(day: NaiveDate) -> NaiveDate {
    start_of(day, first_weekday())
}

fn start_of(day: NaiveDate, first: i64) -> NaiveDate {
    let since = (i64::from(day.weekday().num_days_from_sunday()) - first).rem_euclid(7);
    day - Duration::days(since)
}

/// Whether the clock has 12 hours, as set for the desktop.
pub fn has_12_hours() -> bool {
    if cfg!(test) {
        return false;
    }
    thread_local! {
        // Not there on every desktop, and asking for one that isn't ends the
        // app.
        static DESKTOP: Option<gio::Settings> = gio::SettingsSchemaSource::default()
            .and_then(|known| known.lookup("org.gnome.desktop.interface", true))
            .filter(|schema| schema.has_key("clock-format"))
            .map(|schema| gio::Settings::new(&schema.id()));
    }
    DESKTOP.with(|desktop| {
        desktop
            .as_ref()
            .is_some_and(|desktop| desktop.string("clock-format") == "12h")
    })
}

/// A time of day as the clock shows it.
pub fn time(at: NaiveTime) -> String {
    written(at, has_12_hours())
}

fn written(at: NaiveTime, short: bool) -> String {
    at.format(if short { "%-I:%M %p" } else { "%H:%M" })
        .to_string()
}

/// `hour` o'clock, beside the hours of a day.
pub fn hour(hour: u32) -> String {
    match NaiveTime::from_hms_opt(hour, 0, 0) {
        Some(at) if has_12_hours() => at.format("%-I %p").to_string(),
        _ => format!("{hour:02}:00"),
    }
}

/// A time typed as "9:30", "09:30", "9:30 PM" or "9 pm".
pub fn parse_time(text: &str) -> Option<NaiveTime> {
    let text = text.trim().to_lowercase().replace('.', "");
    let half = [("am", 0), ("pm", 12)]
        .into_iter()
        .find_map(|(name, hours)| Some((text.strip_suffix(name)?.trim_end(), hours)));
    let (clock, later) = match half {
        Some((clock, later)) => (clock, Some(later)),
        None => (&*text, None),
    };
    let (hour, minute) = match clock.split_once(':') {
        Some((_, minute)) if minute.len() != 2 => return None,
        Some(parts) => parts,
        None if later.is_some() => (clock, "00"),
        None => return None,
    };
    let hour: u32 = hour.parse().ok()?;
    let at = NaiveTime::from_hms_opt(hour, minute.parse().ok()?, 0)?;
    match later {
        Some(later) if (1..=12).contains(&hour) => at.with_hour(hour % 12 + later),
        Some(_) => None,
        None => Some(at),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32, minute: u32) -> Option<NaiveTime> {
        NaiveTime::from_hms_opt(hour, minute, 0)
    }

    #[test]
    fn a_time_is_read_as_either_clock_writes_it() {
        for (text, time) in [
            ("9:30", at(9, 30)),
            (" 09:05 ", at(9, 5)),
            ("23:59", at(23, 59)),
            ("9:00 PM", at(21, 0)),
            ("9pm", at(21, 0)),
            ("12:15 a.m.", at(0, 15)),
            ("12 pm", at(12, 0)),
            ("24:00", None),
            ("13:00 pm", None),
            ("0 am", None),
            ("9:5", None),
            ("9", None),
            ("pm", None),
            ("", None),
        ] {
            assert_eq!(parse_time(text), time, "{text}");
        }
        for hour in 0..24 {
            let time = at(hour, 5).unwrap();
            assert_eq!(parse_time(&written(time, true)), Some(time));
        }
    }

    #[test]
    fn a_week_begins_where_the_region_has_it() {
        // As glibc has it for the US, Germany and Egypt.
        assert_eq!(from_locale(19_971_130, 1), 0);
        assert_eq!(from_locale(19_971_130, 2), 1);
        assert_eq!(from_locale(19_971_130, 7), 6);
        let day = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        let start = |first| start_of(day, first).to_string();
        assert_eq!(start(1), "2026-12-28");
        assert_eq!(start(0), "2026-12-27");
        assert_eq!(start(6), "2026-12-26");
    }
}
