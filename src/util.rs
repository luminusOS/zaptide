//! Small formatting helpers shared by the views.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::i18n::{gettext, pgettext};
use jiff::civil::{Date, DateTime, Weekday};
use jiff::{Timestamp, ZonedDateTime};

/// How the desktop writes the time of day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockFormat {
    TwentyFourHour,
    TwelveHour,
}

impl ClockFormat {
    /// Reads GNOME's `clock-format` setting. Unknown values keep 24 hours.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "12h" => Self::TwelveHour,
            _ => Self::TwentyFourHour,
        }
    }
}

// Shared by the whole interface like the language; `update` changes it.
static TWELVE_HOUR: AtomicBool = AtomicBool::new(false);

/// Sets the format `clock` and `moment_stamp` use, and returns whether it changed.
pub fn set_clock_format(format: ClockFormat) -> bool {
    let twelve_hour = format == ClockFormat::TwelveHour;
    TWELVE_HOUR.swap(twelve_hour, Ordering::Relaxed) != twelve_hour
}

fn clock_format() -> ClockFormat {
    if TWELVE_HOUR.load(Ordering::Relaxed) {
        ClockFormat::TwelveHour
    } else {
        ClockFormat::TwentyFourHour
    }
}

fn zoned(unix_seconds: i64) -> Option<ZonedDateTime> {
    let timestamp = Timestamp::from_second(unix_seconds).ok()?;
    Some(timestamp.to_zoned_datetime(jiff::tz::TimeZone::system()))
}

fn today() -> Date {
    ZonedDateTime::now().date()
}

/// Local message time such as "14:05", or "2:05 PM" on a 12-hour desktop.
pub fn clock(unix_seconds: i64) -> String {
    zoned(unix_seconds)
        .map(|when| clock_at(when.datetime()))
        .unwrap_or_default()
}

fn clock_at(when: DateTime) -> String {
    clock_in(when, clock_format())
}

fn clock_in(when: DateTime, format: ClockFormat) -> String {
    if format == ClockFormat::TwentyFourHour {
        return when.strftime("%H:%M").to_string();
    }
    let pattern = if when.hour() < 12 {
        pgettext("12-hour time before noon", "{hour}:{minute} AM")
    } else {
        pgettext("12-hour time after noon", "{hour}:{minute} PM")
    };
    pattern
        .replace("{hour}", &when.strftime("%-I").to_string())
        .replace("{minute}", &when.strftime("%M").to_string())
}

/// WhatsApp transcript timestamp such as `22:41, 8/18/2026`.
pub fn copy_stamp(unix_seconds: i64) -> String {
    zoned(unix_seconds)
        .map(|when| copy_stamp_at(when.datetime()))
        .unwrap_or_default()
}

fn copy_stamp_at(when: DateTime) -> String {
    when.strftime("%-H:%M, %-m/%-d/%-Y").to_string()
}

/// Message-info timestamp with date and minute.
pub fn moment_stamp(unix_seconds: i64) -> String {
    let Some(when) = zoned(unix_seconds) else {
        return String::new();
    };
    let time = clock_at(when.datetime());
    let days = today()
        .since(when.date())
        .map(|span| span.get_days())
        .unwrap_or(i32::MAX);
    match days {
        0 => time,
        1 => gettext("Yesterday at {time}").replace("{time}", &time),
        2..=6 => gettext("{day} at {time}")
            .replace("{day}", &weekday_name(when.date()))
            .replace("{time}", &time),
        _ => gettext("{day} at {time}")
            .replace("{day}", &short_date(when.date()))
            .replace("{time}", &time),
    }
}

/// Conversation day-separator label.
pub fn day_label(unix_seconds: i64) -> String {
    let Some(when) = zoned(unix_seconds) else {
        return String::new();
    };
    let date = when.date();
    let today = today();
    let days = today
        .since(date)
        .map(|span| span.get_days())
        .unwrap_or(i32::MAX);
    match days {
        0 => gettext("Today"),
        1 => gettext("Yesterday"),
        2..=6 => weekday_name(date),
        _ => long_date(date),
    }
}

/// Whether two Unix times fall on the same local calendar day.
pub fn same_day(first: i64, second: i64) -> bool {
    match (zoned(first), zoned(second)) {
        (Some(first), Some(second)) => first.date() == second.date(),
        _ => first == second,
    }
}

#[cfg(test)]
pub fn noon_today() -> i64 {
    today()
        .at(12, 0, 0, 0)
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .map(|noon| noon.timestamp().as_second())
        .unwrap_or_else(|_| now())
}

fn weekday_name(date: Date) -> String {
    match date.weekday() {
        Weekday::Monday => pgettext("weekday", "Monday"),
        Weekday::Tuesday => pgettext("weekday", "Tuesday"),
        Weekday::Wednesday => pgettext("weekday", "Wednesday"),
        Weekday::Thursday => pgettext("weekday", "Thursday"),
        Weekday::Friday => pgettext("weekday", "Friday"),
        Weekday::Saturday => pgettext("weekday", "Saturday"),
        Weekday::Sunday => pgettext("weekday", "Sunday"),
    }
}

/// Month name as it reads inside a full date.
fn month_name(date: Date) -> String {
    match date.month() {
        1 => pgettext("month in a date", "January"),
        2 => pgettext("month in a date", "February"),
        3 => pgettext("month in a date", "March"),
        4 => pgettext("month in a date", "April"),
        5 => pgettext("month in a date", "May"),
        6 => pgettext("month in a date", "June"),
        7 => pgettext("month in a date", "July"),
        8 => pgettext("month in a date", "August"),
        9 => pgettext("month in a date", "September"),
        10 => pgettext("month in a date", "October"),
        11 => pgettext("month in a date", "November"),
        _ => pgettext("month in a date", "December"),
    }
}

fn short_month_name(date: Date) -> String {
    match date.month() {
        1 => pgettext("short month in a date", "Jan"),
        2 => pgettext("short month in a date", "Feb"),
        3 => pgettext("short month in a date", "Mar"),
        4 => pgettext("short month in a date", "Apr"),
        5 => pgettext("short month in a date", "May"),
        6 => pgettext("short month in a date", "Jun"),
        7 => pgettext("short month in a date", "Jul"),
        8 => pgettext("short month in a date", "Aug"),
        9 => pgettext("short month in a date", "Sep"),
        10 => pgettext("short month in a date", "Oct"),
        11 => pgettext("short month in a date", "Nov"),
        _ => pgettext("short month in a date", "Dec"),
    }
}

fn short_date(date: Date) -> String {
    pgettext("short date", "{day} {month} {year}")
        .replace("{day}", &date.day().to_string())
        .replace("{month}", &short_month_name(date))
        .replace("{year}", &date.year().to_string())
}

fn long_date(date: Date) -> String {
    pgettext("full date", "{weekday}, {day} {month} {year}")
        .replace("{weekday}", &weekday_name(date))
        .replace("{day}", &date.day().to_string())
        .replace("{month}", &month_name(date))
        .replace("{year}", &date.year().to_string())
}

/// The current time as a Unix timestamp.
pub fn now() -> i64 {
    Timestamp::now().as_second()
}

/// Duration such as "0:12".
pub fn duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// File size in SI units, localized by GLib, such as "1.2 MB".
pub fn bytes(size: u64) -> String {
    gtk4::glib::format_size(size).into()
}

/// Formats an international phone number using country-specific grouping.
pub fn phone(digits: &str) -> String {
    let digits: String = digits.chars().filter(char::is_ascii_digit).collect();

    if digits.is_empty() {
        return String::new();
    }

    let international = format!("+{digits}");

    if let Ok(number) = phonenumber::parse(None, &international)
        && phonenumber::is_valid(&number)
    {
        let formatted = number
            .format()
            .mode(phonenumber::Mode::International)
            .to_string();
        if formatted
            .chars()
            .filter(char::is_ascii_digit)
            .eq(digits.chars())
        {
            return formatted;
        }
    }

    // Formatting a chat ID for display or copying must preserve every digit.
    let mut out = String::from("+");

    for (index, character) in digits.chars().enumerate() {
        if index == 2 || (index > 2 && (index - 2) % 3 == 0) {
            out.push(' ');
        }
        out.push(character);
    }

    out
}

/// Stable id-derived avatar hue.
pub fn hue(seed: &str) -> f32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in seed.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    (hash % 360) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exact output for each weekday and month, a leap day, single-digit days
    /// and months, midnight, noon, 23:59, year boundaries and short years.
    #[test]
    fn dates_and_times_keep_their_exact_wording() {
        type Golden = (
            (i16, i8, i8, i8, i8),
            &'static str,
            &'static str,
            &'static str,
            &'static str,
        );
        let goldens: &[Golden] = &[
            (
                (2024, 2, 29, 0, 0),
                "00:00",
                "0:00, 2/29/2024",
                "29 Feb 2024",
                "Thursday, 29 February 2024",
            ),
            (
                (2024, 1, 1, 0, 0),
                "00:00",
                "0:00, 1/1/2024",
                "1 Jan 2024",
                "Monday, 1 January 2024",
            ),
            (
                (2023, 12, 31, 23, 59),
                "23:59",
                "23:59, 12/31/2023",
                "31 Dec 2023",
                "Sunday, 31 December 2023",
            ),
            (
                (2026, 1, 5, 12, 0),
                "12:00",
                "12:00, 1/5/2026",
                "5 Jan 2026",
                "Monday, 5 January 2026",
            ),
            (
                (2026, 2, 3, 9, 7),
                "09:07",
                "9:07, 2/3/2026",
                "3 Feb 2026",
                "Tuesday, 3 February 2026",
            ),
            (
                (2026, 3, 4, 13, 30),
                "13:30",
                "13:30, 3/4/2026",
                "4 Mar 2026",
                "Wednesday, 4 March 2026",
            ),
            (
                (2026, 4, 9, 1, 1),
                "01:01",
                "1:01, 4/9/2026",
                "9 Apr 2026",
                "Thursday, 9 April 2026",
            ),
            (
                (2026, 5, 15, 11, 59),
                "11:59",
                "11:59, 5/15/2026",
                "15 May 2026",
                "Friday, 15 May 2026",
            ),
            (
                (2026, 6, 20, 12, 1),
                "12:01",
                "12:01, 6/20/2026",
                "20 Jun 2026",
                "Saturday, 20 June 2026",
            ),
            (
                (2026, 7, 26, 18, 45),
                "18:45",
                "18:45, 7/26/2026",
                "26 Jul 2026",
                "Sunday, 26 July 2026",
            ),
            (
                (2026, 8, 18, 22, 41),
                "22:41",
                "22:41, 8/18/2026",
                "18 Aug 2026",
                "Tuesday, 18 August 2026",
            ),
            (
                (2026, 9, 30, 6, 5),
                "06:05",
                "6:05, 9/30/2026",
                "30 Sep 2026",
                "Wednesday, 30 September 2026",
            ),
            (
                (2026, 10, 10, 10, 10),
                "10:10",
                "10:10, 10/10/2026",
                "10 Oct 2026",
                "Saturday, 10 October 2026",
            ),
            (
                (2026, 11, 1, 0, 59),
                "00:59",
                "0:59, 11/1/2026",
                "1 Nov 2026",
                "Sunday, 1 November 2026",
            ),
            (
                (2026, 12, 25, 23, 0),
                "23:00",
                "23:00, 12/25/2026",
                "25 Dec 2026",
                "Friday, 25 December 2026",
            ),
            (
                (2000, 2, 29, 12, 0),
                "12:00",
                "12:00, 2/29/2000",
                "29 Feb 2000",
                "Tuesday, 29 February 2000",
            ),
            (
                (1970, 1, 1, 0, 0),
                "00:00",
                "0:00, 1/1/1970",
                "1 Jan 1970",
                "Thursday, 1 January 1970",
            ),
            (
                (999, 7, 4, 5, 6),
                "05:06",
                "5:06, 7/4/999",
                "4 Jul 999",
                "Thursday, 4 July 999",
            ),
            (
                (9999, 12, 31, 23, 59),
                "23:59",
                "23:59, 12/31/9999",
                "31 Dec 9999",
                "Friday, 31 December 9999",
            ),
        ];
        for &((year, month, day, hour, minute), clock, copy, short, long) in goldens {
            let when = jiff::civil::date(year, month, day).at(hour, minute, 0, 0);
            assert_eq!(clock_at(when), clock, "{when}");
            assert_eq!(copy_stamp_at(when), copy, "{when}");
            assert_eq!(short_date(when.date()), short, "{when}");
            assert_eq!(long_date(when.date()), long, "{when}");
            assert_eq!(
                weekday_name(when.date()),
                long.split(',').next().unwrap(),
                "{when}"
            );
        }
    }

    #[test]
    fn twelve_hour_times_name_midnight_and_noon() {
        for (hour, minute, expected) in [
            (0, 0, "12:00 AM"),
            (0, 59, "12:59 AM"),
            (1, 1, "1:01 AM"),
            (11, 59, "11:59 AM"),
            (12, 0, "12:00 PM"),
            (12, 1, "12:01 PM"),
            (13, 5, "1:05 PM"),
            (23, 59, "11:59 PM"),
        ] {
            let when = jiff::civil::date(2026, 5, 15).at(hour, minute, 0, 0);
            assert_eq!(clock_in(when, ClockFormat::TwelveHour), expected);
        }
    }

    #[test]
    fn only_the_twelve_hour_setting_leaves_24_hours() {
        assert_eq!(ClockFormat::from_setting("12h"), ClockFormat::TwelveHour);
        for value in ["24h", "", "12", "12H", "locale"] {
            assert_eq!(
                ClockFormat::from_setting(value),
                ClockFormat::TwentyFourHour,
                "{value:?}"
            );
        }
    }

    /// Full date, short date, May in both forms, and 00:05 and 12:05 on a
    /// 12-hour clock, for each language in `data/po/LINGUAS`.
    #[test]
    #[ignore = "compile the .po catalogues into target/locale with msgfmt first"]
    fn dates_and_times_follow_the_interface_language() {
        use crate::settings::Language;
        let goldens = [
            (
                "de",
                Language::German,
                [
                    "Donnerstag, 29. Februar 2024",
                    "29. Feb. 2024",
                    "Freitag, 15. Mai 2026",
                    "15. Mai 2026",
                    "12:05 AM",
                    "12:05 PM",
                ],
            ),
            (
                "es",
                Language::Spanish,
                [
                    "jueves, 29 de febrero de 2024",
                    "29 feb 2024",
                    "viernes, 15 de mayo de 2026",
                    "15 may 2026",
                    "12:05 a.\u{a0}m.",
                    "12:05 p.\u{a0}m.",
                ],
            ),
            (
                "it",
                Language::Italian,
                [
                    "giovedì 29 febbraio 2024",
                    "29 feb 2024",
                    "venerdì 15 maggio 2026",
                    "15 mag 2026",
                    "12:05 AM",
                    "12:05 PM",
                ],
            ),
            (
                "pt_BR",
                Language::PortugueseBrazil,
                [
                    "quinta-feira, 29 de fevereiro de 2024",
                    "29 de fev. de 2024",
                    "sexta-feira, 15 de maio de 2026",
                    "15 de mai. de 2026",
                    "12:05 AM",
                    "12:05 PM",
                ],
            ),
            (
                "tr_TR",
                Language::Turkish,
                [
                    "29 Şubat 2024 Perşembe",
                    "29 Şub 2024",
                    "15 Mayıs 2026 Cuma",
                    "15 May 2026",
                    "ÖÖ 12:05",
                    "ÖS 12:05",
                ],
            ),
        ];
        // The selected catalogue lasts for the process, so each language gets its own.
        if let Ok(code) = std::env::var("ZAPTIDE_TEST_DATE_LOCALE") {
            let (_, language, expected) = goldens
                .into_iter()
                .find(|(known, _, _)| *known == code)
                .unwrap();
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
            crate::i18n::select_catalog_for_test(&dir, language);
            let leap_day = jiff::civil::date(2024, 2, 29);
            let may = jiff::civil::date(2026, 5, 15);
            let twelve_hour = |hour| clock_in(may.at(hour, 5, 0, 0), ClockFormat::TwelveHour);
            assert_eq!(
                [
                    long_date(leap_day),
                    short_date(leap_day),
                    long_date(may),
                    short_date(may),
                    twelve_hour(0),
                    twelve_hour(12),
                ],
                expected
            );
            for month in 1..=12 {
                let date = jiff::civil::date(2026, month, 1);
                for text in [long_date(date), short_date(date)] {
                    assert!(!text.contains(['{', '}']), "{text}");
                }
            }
            let week: std::collections::HashSet<_> = (1..=7)
                .map(|day| weekday_name(jiff::civil::date(2026, 6, day)))
                .collect();
            assert_eq!(week.len(), 7);
            assert!(!week.contains("Monday"));
            return;
        }
        for (code, _, _) in goldens {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "util::tests::dates_and_times_follow_the_interface_language",
                    "--ignored",
                ])
                .env("ZAPTIDE_TEST_DATE_LOCALE", code)
                .status()
                .unwrap();
            assert!(child.success(), "{code}");
        }
    }

    #[test]
    fn phone_numbers_are_grouped() {
        assert_eq!(phone("905441234567"), "+90 544 123 45 67");
        assert_eq!(phone("905321234567"), "+90 532 123 45 67");
        assert_eq!(phone("393331234567"), "+39 333 123 4567");
        assert_eq!(phone("12025550137"), "+1 202-555-0137");
        assert_eq!(phone(""), "");
    }

    #[test]
    fn phone_display_never_changes_chat_number_digits() {
        let stored = "4402079460018";
        assert_eq!(
            phone(stored)
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>(),
            stored
        );
    }

    #[test]
    fn sizes_and_durations_read_naturally() {
        assert_eq!(bytes(1), "1 byte");
        assert_eq!(bytes(512), "512 bytes");
        assert_eq!(bytes(2_048), "2.0\u{a0}kB");
        assert_eq!(bytes(5 * 1024 * 1024), "5.2\u{a0}MB");
        assert_eq!(duration(75), "1:15");
    }
}
