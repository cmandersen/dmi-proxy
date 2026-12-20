//! Points in time: reading the dates that clients and DMI give, and writing them the way PHP did.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// A second, and how far the clock that named it is from UTC.
///
/// The distance is kept so that a date is written back with the zone it was given in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    /// Seconds since 1970 in UTC.
    pub seconds: i64,
    /// Seconds east of UTC.
    pub offset: i32,
}

/// A date as a client gave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Given {
    pub stamp: Stamp,
    /// Whether the day exists. 29 February 2023 does not: it is read as 1 March, but it is not a valid date.
    pub real: bool,
}

impl Stamp {
    pub fn utc(seconds: i64) -> Stamp {
        Stamp { seconds, offset: 0 }
    }

    /// Read a date, with or without a time. `None` when the text is not one, or when its day does not exist.
    pub fn parse(text: &str) -> Option<Stamp> {
        read(text).filter(|given| given.real).map(|given| given.stamp)
    }

    /// The stamp as `2024-01-15T12:00:00+01:00`, which is PHP's format `c`.
    pub fn iso(&self) -> String {
        let local = self.seconds + i64::from(self.offset);
        let (year, month, day) = civil(local.div_euclid(DAY));
        let second = local.rem_euclid(DAY);
        let offset = i64::from(self.offset.abs());

        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
            second / HOUR,
            second % HOUR / MINUTE,
            second % MINUTE,
            if self.offset < 0 { '-' } else { '+' },
            offset / HOUR,
            offset % HOUR / MINUTE,
        )
    }
}

/// Read a date the way it is written in ISO 8601, a little more loosely.
///
/// The date is `2024-01-15`, `2024-1-5`, `2024-01`, `20240115` or, as it is written in Denmark, `15-01-2024`.
/// A time may follow after a `T` or a space: `12`, `12:30`, `12:30:45` or `12:30:45.5`. A zone may end it: `Z`,
/// `UTC`, `+01`, `+0100` or `+01:00`. Without a zone the time is UTC.
///
/// PHP read many more ways to write a date, such as `5 January 2024`, `01/05/2024` and `2024-W01`. Those are
/// not read here.
pub fn read(text: &str) -> Option<Given> {
    let text = text.trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}']);
    let end = text
        .find(|character: char| !character.is_ascii_digit() && character != '-')
        .unwrap_or(text.len());
    let (year, month, day) = date(&text[..end])?;
    let rest = &text[end..];

    let (second_of_day, rest) = match time(rest) {
        Some((seconds, rest)) => (seconds, rest),
        None => (0, rest),
    };
    let offset = zone(rest)?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    Some(Given {
        stamp: Stamp {
            seconds: (days(year, month, 1) + day - 1) * DAY + second_of_day - i64::from(offset),
            offset,
        },
        real: day <= days_in(year, month),
    })
}

fn date(text: &str) -> Option<(i64, i64, i64)> {
    let parts: Vec<&str> = text.split('-').collect();
    let number = |text: &str, shortest: usize, longest: usize| -> Option<i64> {
        ((shortest..=longest).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
    };

    match parts[..] {
        [whole] if whole.len() == 8 => Some((
            number(&whole[..4], 4, 4)?,
            number(&whole[4..6], 2, 2)?,
            number(&whole[6..], 2, 2)?,
        )),
        [year, month] => Some((number(year, 4, 4)?, number(month, 1, 2)?, 1)),
        [year, month, day] if year.len() == 4 => Some((number(year, 4, 4)?, number(month, 1, 2)?, number(day, 1, 2)?)),
        [day, month, year] => Some((number(year, 4, 4)?, number(month, 1, 2)?, number(day, 1, 2)?)),
        _ => None,
    }
}

/// The time at the start of `text` as seconds into the day, and what follows it. `None` when no time starts it.
fn time(text: &str) -> Option<(i64, &str)> {
    let after_mark = text.strip_prefix(['T', 't']).or_else(|| {
        let trimmed = text.trim_start_matches(' ');
        (trimmed.len() < text.len() && trimmed.starts_with(|character: char| character.is_ascii_digit()))
            .then_some(trimmed)
    })?;

    let (hour, mut rest) = digits(after_mark)?;
    let mut minute = 0;
    let mut second = 0;

    if let Some((value, after)) = rest.strip_prefix(':').and_then(digits) {
        minute = value;
        rest = after;

        if let Some((value, after)) = rest.strip_prefix(':').and_then(digits) {
            second = value;
            rest = after;

            // Parts of a second are read and dropped, as PHP dropped them.
            if let Some(fraction) = rest.strip_prefix('.') {
                let after = fraction.trim_start_matches(|character: char| character.is_ascii_digit());
                if after.len() == fraction.len() {
                    return None;
                }
                rest = after;
            }
        }
    }

    // Midnight may be written as 24:00, and a leap second as :60. Both are the start of what comes next.
    (hour <= 24 && minute <= 59 && second <= 60).then_some((hour * HOUR + minute * MINUTE + second, rest))
}

/// One or two digits at the start of `text`, and what follows them.
fn digits(text: &str) -> Option<(i64, &str)> {
    let length = text.bytes().take(2).take_while(u8::is_ascii_digit).count();
    let (number, rest) = text.split_at(length);

    Some((number.parse().ok()?, rest))
}

/// The zone that ends a date, as seconds east of UTC. `None` when the text is something else.
fn zone(text: &str) -> Option<i32> {
    let text = text.trim_start_matches(' ');
    if text.is_empty() || text.eq_ignore_ascii_case("z") || text.eq_ignore_ascii_case("utc") {
        return Some(0);
    }

    let (sign, rest) = match text.as_bytes()[0] {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    if !rest.is_ascii() {
        return None;
    }
    let (hours, minutes) = match rest.len() {
        2 => (rest, "00"),
        4 => rest.split_at(2),
        5 if rest.as_bytes()[2] == b':' => (&rest[..2], &rest[3..]),
        _ => return None,
    };
    if !hours.bytes().chain(minutes.bytes()).all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    let hours: i32 = hours.parse().ok()?;
    let minutes: i32 = minutes.parse().ok()?;

    (hours <= 23 && minutes <= 59).then_some(sign * (hours * 3600 + minutes * 60))
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in(year: i64, month: i64) -> i64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 31,
    }
}

/// The days from 1 January 1970 to a date.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;

    era * 146_097 + day_of_era - 719_468
}

/// The date that is this many days after 1 January 1970.
fn civil(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);

    (year, month, day)
}

/// What time it is. Tests set the time themselves.
#[derive(Clone)]
pub struct Clock(Option<Arc<AtomicI64>>);

impl Clock {
    pub fn system() -> Clock {
        Clock(None)
    }

    /// A clock that stands still until it is set.
    #[cfg(test)]
    pub fn at(seconds: i64) -> Clock {
        Clock(Some(Arc::new(AtomicI64::new(seconds))))
    }

    #[cfg(test)]
    pub fn set(&self, seconds: i64) {
        self.0
            .as_ref()
            .expect("only a test clock is set")
            .store(seconds, Ordering::SeqCst);
    }

    /// Seconds since 1970 in UTC.
    pub fn now(&self) -> i64 {
        match &self.0 {
            Some(seconds) => seconds.load(Ordering::SeqCst),
            None => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs() as i64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(text: &str) -> Option<String> {
        Stamp::parse(text).map(|stamp| stamp.iso())
    }

    #[test]
    fn a_date_is_midnight_in_utc() {
        assert_eq!(Stamp::parse("2024-01-01"), Some(Stamp::utc(1_704_067_200)));
        assert_eq!(iso("2024-01-01").as_deref(), Some("2024-01-01T00:00:00+00:00"));
        assert_eq!(iso("2024-1-5").as_deref(), Some("2024-01-05T00:00:00+00:00"));
        assert_eq!(iso("2024-02").as_deref(), Some("2024-02-01T00:00:00+00:00"));
        assert_eq!(iso("20240105").as_deref(), Some("2024-01-05T00:00:00+00:00"));
        assert_eq!(iso(" 2024-01-05 ").as_deref(), Some("2024-01-05T00:00:00+00:00"));
    }

    #[test]
    fn a_date_can_be_written_with_the_day_first() {
        assert_eq!(iso("05-01-2024").as_deref(), Some("2024-01-05T00:00:00+00:00"));
        assert_eq!(iso("5-1-2024").as_deref(), Some("2024-01-05T00:00:00+00:00"));
    }

    #[test]
    fn a_time_can_follow_the_date() {
        let read = [
            ("2024-01-01T12:30:45Z", "2024-01-01T12:30:45+00:00"),
            ("2024-01-01t12:30:45z", "2024-01-01T12:30:45+00:00"),
            ("2024-01-01 12:00", "2024-01-01T12:00:00+00:00"),
            ("2024-01-01T12", "2024-01-01T12:00:00+00:00"),
            ("2024-01-01T0:0:0", "2024-01-01T00:00:00+00:00"),
            ("2024-01-01T00:00:00.123Z", "2024-01-01T00:00:00+00:00"),
            ("2024-01-01T00:00:00.5", "2024-01-01T00:00:00+00:00"),
            ("2024-01-01T00:00Z", "2024-01-01T00:00:00+00:00"),
            ("2024-01-01Z", "2024-01-01T00:00:00+00:00"),
            ("2024-01-01T00:00:00 UTC", "2024-01-01T00:00:00+00:00"),
        ];

        for (text, expected) in read {
            assert_eq!(iso(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn a_zone_is_kept_when_the_date_is_written_back() {
        let read = [
            ("2024-01-01T12:00:00+02:00", "2024-01-01T12:00:00+02:00", 1_704_103_200),
            ("2024-01-01T00:00:00+0100", "2024-01-01T00:00:00+01:00", 1_704_063_600),
            ("2024-01-01T00:00:00+01", "2024-01-01T00:00:00+01:00", 1_704_063_600),
            ("2024-01-01T00:00:00 +01:00", "2024-01-01T00:00:00+01:00", 1_704_063_600),
            ("2024-01-01T00:00:00-01:00", "2024-01-01T00:00:00-01:00", 1_704_070_800),
            ("2024-01-01T00:00:00+01:30", "2024-01-01T00:00:00+01:30", 1_704_061_800),
            ("2024-01-01T00:00:00-00:00", "2024-01-01T00:00:00+00:00", 1_704_067_200),
            ("2024-01-01T00:00:00+14:00", "2024-01-01T00:00:00+14:00", 1_704_016_800),
        ];

        for (text, expected, seconds) in read {
            let stamp = Stamp::parse(text).unwrap();

            assert_eq!(stamp.iso(), expected, "{text}");
            assert_eq!(stamp.seconds, seconds, "{text}");
        }
    }

    #[test]
    fn the_end_of_a_day_is_the_start_of_the_next() {
        assert_eq!(
            iso("2024-01-01T24:00:00Z").as_deref(),
            Some("2024-01-02T00:00:00+00:00")
        );
        assert_eq!(
            iso("2024-01-01T23:59:60Z").as_deref(),
            Some("2024-01-02T00:00:00+00:00")
        );
        assert_eq!(iso("2024-12-31T24:00").as_deref(), Some("2025-01-01T00:00:00+00:00"));
    }

    #[test]
    fn a_day_that_does_not_exist_is_read_as_the_days_after_the_month_but_is_not_a_date() {
        let given = read("2023-02-29").unwrap();

        assert!(!given.real);
        assert_eq!(given.stamp.iso(), "2023-03-01T00:00:00+00:00");
        assert_eq!(Stamp::parse("2023-02-29"), None);
        assert_eq!(Stamp::parse("2024-02-30"), None);
        assert!(read("2024-02-29").unwrap().real);
        assert!(!read("2024-04-31").unwrap().real);
    }

    #[test]
    fn the_first_and_the_last_years_can_be_written() {
        assert_eq!(iso("0001-01-01").as_deref(), Some("0001-01-01T00:00:00+00:00"));
        assert_eq!(iso("9999-12-31").as_deref(), Some("9999-12-31T00:00:00+00:00"));
        assert_eq!(
            iso("1969-12-31T23:59:59Z").as_deref(),
            Some("1969-12-31T23:59:59+00:00")
        );
        assert_eq!(Stamp::parse("1970-01-01"), Some(Stamp::utc(0)));
        assert_eq!(
            Stamp::parse("1900-03-01").map(|stamp| stamp.seconds),
            Some(-2_203_891_200)
        );
    }

    #[test]
    fn what_is_not_a_date_is_not_read() {
        let texts = [
            "",
            "abc",
            "tomorrow",
            "now",
            "2024",
            "1704067200",
            "2024-13-01",
            "2024-00-10",
            "2024-01-00",
            "2024-01-32",
            "2024-01-01T25:00:00",
            "2024-01-01T12:60:00",
            "2024-01-01T12:00:61",
            "2024-01-01T00:00:00,5Z",
            "2024-01-01T00:00:00.Z",
            "2024-01-01T00:00:00+25:00",
            "2024-01-01T00:00:00+01:60",
            "2024-01-01T00:00:00+1",
            "2024-01-01T00:00:00 Europe/Copenhagen",
            "2024-01-01T",
            "2024-01-01 x",
            "2024-01-01-01:00",
            "24-01-01",
            "2024/01/01",
            "01/02/2024",
            "1 January 2024",
            "2024-W01",
            "2024-001",
            "@1704067200",
            "+2024-01-01",
            "2024-01-01T00:00:00ZZ",
            "2024-01-01T00:00:00+aæb",
            "2024-01-01Tæ",
            "æ",
        ];

        for text in texts {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn every_day_is_written_back_as_it_was_read() {
        // Each day from 1890 to 2110 by its number, and then through text and back.
        let mut day = days(1890, 1, 1);
        let mut seen = 0;

        while civil(day).0 < 2110 {
            let (year, month, date) = civil(day);
            let text = format!("{year:04}-{month:02}-{date:02}");
            let stamp = Stamp::parse(&text).unwrap_or_else(|| panic!("{text} is a date"));

            assert_eq!(stamp.seconds, day * DAY, "{text}");
            assert_eq!(stamp.iso(), format!("{text}T00:00:00+00:00"));
            day += 1;
            seen += 1;
        }

        assert_eq!(seen, 80_353);
    }

    #[test]
    fn a_test_clock_stands_still_until_it_is_set() {
        let clock = Clock::at(100);
        let same = clock.clone();

        assert_eq!(clock.now(), 100);
        same.set(250);
        assert_eq!(clock.now(), 250);
        assert!(Clock::system().now() > 1_700_000_000);
    }
}
