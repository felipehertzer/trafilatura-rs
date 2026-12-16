//! A date and time as a page writes it: the wall-clock reading, with its offset from UTC when the
//! page states one. Readings without an offset are taken in the machine's time zone when two
//! dates are placed on the time line.

use std::fmt::Write;

use chrono::{Datelike, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};

/// Hours, minutes, seconds and microseconds.
type Clock = (u32, u32, u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub wall: NaiveDateTime,
    /// Seconds east of UTC, when the page states it.
    pub offset: Option<i32>,
}

const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

impl Stamp {
    /// Midnight of a day; None for a day that does not exist or a year outside 1 to 9999.
    pub fn date(year: i64, month: i64, day: i64) -> Option<Stamp> {
        Stamp::at(year, month, day, (0, 0, 0, 0), None)
    }

    /// A time of a day: hour, minute, second and microsecond.
    pub fn at(year: i64, month: i64, day: i64, time: Clock, offset: Option<i32>) -> Option<Stamp> {
        if !(1..=9999).contains(&year) {
            return None;
        }
        let date =
            NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, u32::try_from(month).ok()?, u32::try_from(day).ok()?)?;
        let time = NaiveTime::from_hms_micro_opt(time.0, time.1, time.2, time.3)?;
        Some(Stamp { wall: date.and_time(time), offset })
    }

    /// The instant a UTC timestamp names (whole seconds), with a zero offset.
    pub fn from_timestamp(seconds: i64) -> Option<Stamp> {
        let instant = chrono::DateTime::from_timestamp(seconds, 0)?;
        let wall = instant.naive_utc();
        (1..=9999).contains(&wall.year()).then_some(Stamp { wall, offset: Some(0) })
    }

    /// The end of today in the machine's time zone (23:59:59.999999).
    pub fn end_of_today() -> Stamp {
        let today = Local::now().date_naive();
        Stamp { wall: today.and_hms_micro_opt(23, 59, 59, 999_999).expect("a valid time"), offset: None }
    }

    /// The reading in ISO 8601 as Python's `isoformat` writes it: microseconds when there are
    /// some, the offset as `+HH:MM` (with seconds when it has some).
    pub fn isoformat(&self) -> String {
        let mut out = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.wall.year(),
            self.wall.month(),
            self.wall.day(),
            self.wall.hour(),
            self.wall.minute(),
            self.wall.second()
        );
        let micros = self.wall.nanosecond() / 1000;
        if micros != 0 {
            let _ = write!(out, ".{micros:06}");
        }
        if let Some(offset) = self.offset {
            let sign = if offset < 0 { '-' } else { '+' };
            let seconds = offset.unsigned_abs();
            let _ = write!(out, "{sign}{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
            if seconds % 60 != 0 {
                let _ = write!(out, ":{:02}", seconds % 60);
            }
        }
        out
    }

    pub fn year(&self) -> i32 {
        self.wall.year()
    }

    /// Microseconds since 1970-01-01 UTC.
    pub fn timestamp(&self) -> i64 {
        let micros = |wall: NaiveDateTime| wall.and_utc().timestamp_micros();
        match self.offset {
            Some(offset) => micros(self.wall) - i64::from(offset) * 1_000_000,
            None => micros(self.wall) - i64::from(local_offset(self.wall)) * 1_000_000,
        }
    }

    /// The reading written with a strftime format (the C locale's names).
    pub fn format(&self, format: &str) -> String {
        let mut out = String::with_capacity(format.len() + 8);
        let mut chars = format.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                out.push(ch);
                continue;
            }
            let Some(directive) = chars.next() else {
                out.push('%');
                break;
            };
            if directive == ':' && chars.peek() == Some(&'z') {
                chars.next();
                out.push_str(&self.offset_text(true));
                continue;
            }
            self.push_directive(&mut out, directive);
        }
        out
    }

    fn push_directive(&self, out: &mut String, directive: char) {
        let wall = self.wall;
        let hour12 = match wall.hour() % 12 {
            0 => 12,
            other => other,
        };
        let piece = match directive {
            'a' => DAY_NAMES[wall.weekday().num_days_from_monday() as usize][..3].to_owned(),
            'A' => DAY_NAMES[wall.weekday().num_days_from_monday() as usize].to_owned(),
            'b' | 'h' => MONTH_NAMES[wall.month0() as usize][..3].to_owned(),
            'B' => MONTH_NAMES[wall.month0() as usize].to_owned(),
            'c' => self.format("%a %b %e %H:%M:%S %Y"),
            'C' => format!("{:02}", wall.year() / 100),
            'd' => format!("{:02}", wall.day()),
            'D' | 'x' => self.format("%m/%d/%y"),
            'e' => format!("{:>2}", wall.day()),
            'f' => format!("{:06}", wall.nanosecond() / 1000),
            'F' => self.format("%Y-%m-%d"),
            'G' => format!("{:04}", wall.iso_week().year()),
            'g' => format!("{:02}", wall.iso_week().year() % 100),
            'H' => format!("{:02}", wall.hour()),
            'I' => format!("{hour12:02}"),
            'j' => format!("{:03}", wall.ordinal()),
            'k' => format!("{:>2}", wall.hour()),
            'l' => format!("{hour12:>2}"),
            'm' => format!("{:02}", wall.month()),
            'M' => format!("{:02}", wall.minute()),
            'n' => "\n".to_owned(),
            'p' => (if wall.hour() < 12 { "AM" } else { "PM" }).to_owned(),
            'r' => self.format("%I:%M:%S %p"),
            'R' => self.format("%H:%M"),
            's' => (self.timestamp().div_euclid(1_000_000)).to_string(),
            'S' => format!("{:02}", wall.second()),
            't' => "\t".to_owned(),
            'T' | 'X' => self.format("%H:%M:%S"),
            'u' => wall.weekday().number_from_monday().to_string(),
            'U' => format!("{:02}", (wall.ordinal0() + 7 - wall.weekday().num_days_from_sunday()) / 7),
            'V' => format!("{:02}", wall.iso_week().week()),
            'w' => wall.weekday().num_days_from_sunday().to_string(),
            'W' => format!("{:02}", (wall.ordinal0() + 7 - wall.weekday().num_days_from_monday()) / 7),
            'y' => format!("{:02}", wall.year() % 100),
            'Y' => format!("{:04}", wall.year()),
            'z' => self.offset_text(false),
            'Z' => match self.offset {
                None => String::new(),
                Some(0) => "UTC".to_owned(),
                Some(_) => format!("UTC{}", self.offset_text(true)),
            },
            '%' => "%".to_owned(),
            other => format!("%{other}"),
        };
        out.push_str(&piece);
    }

    /// `+HHMM` (`+HH:MM` with `colon`), seconds added when there are any; empty without an offset.
    fn offset_text(&self, colon: bool) -> String {
        let Some(offset) = self.offset else { return String::new() };
        let sign = if offset < 0 { '-' } else { '+' };
        let total = offset.unsigned_abs();
        let (hours, minutes, seconds) = (total / 3600, total % 3600 / 60, total % 60);
        let separator = if colon { ":" } else { "" };
        let mut text = format!("{sign}{hours:02}{separator}{minutes:02}");
        if seconds != 0 {
            let _ = write!(text, "{separator}{seconds:02}");
        }
        text
    }
}

/// The machine's offset from UTC at a wall-clock reading: in a repeated hour the first one, in a
/// skipped hour the one before the change.
fn local_offset(wall: NaiveDateTime) -> i32 {
    use chrono::Offset;
    match Local.from_local_datetime(&wall) {
        LocalResult::Single(found) => found.offset().fix().local_minus_utc(),
        LocalResult::Ambiguous(first, _) => first.offset().fix().local_minus_utc(),
        LocalResult::None => {
            let around = |shift: i64| {
                Local
                    .from_local_datetime(&(wall + chrono::Duration::days(shift)))
                    .earliest()
                    .map_or(0, |found| found.offset().fix().local_minus_utc())
            };
            around(-1).min(around(1))
        }
    }
}

/// An ISO 8601 date, with a time after any one-byte separator: `2020-01-31`, `20200131`,
/// `2020-W05-5`, `2020-01-31T10:30:00.5+01:00`, `2020-01-31 10:30Z`. Hour 24 with nothing after it
/// is midnight of the next day.
pub fn read_iso(text: &str) -> Option<Stamp> {
    if text.chars().count() < 7 {
        return None;
    }
    let bytes = text.as_bytes();
    let separator = date_end(bytes)?;
    let (year, month, day) = read_iso_date(&bytes[..separator.min(bytes.len())], separator)?;
    let mut time = (0, 0, 0, 0);
    let mut offset = None;
    if bytes.len() > separator {
        let (read, zone) = read_iso_time(&bytes[separator + 1..])?;
        time = read;
        offset = zone;
    }
    let (mut year, mut month, mut day) = (i64::from(year), i64::from(month), i64::from(day));
    if time.0 == 24 && (1..=12).contains(&month) {
        let days = days_in_month(year, month);
        if (1..=days).contains(&day) {
            if (time.1, time.2, time.3) != (0, 0, 0) {
                return None;
            }
            time.0 = 0;
            day += 1;
            if day > days {
                day = 1;
                month += 1;
                if month > 12 {
                    month = 1;
                    year += 1;
                }
            }
        }
    }
    Stamp::at(year, month, day, time, offset)
}

/// The end (23:59:59.999999) of the day a date alone names, as Python's `date.fromisoformat`
/// reads it: `2026-12-01`, `20261201`, `2026-W48-2`; None for a text with a time or no date.
pub fn end_of_iso_day(text: &str) -> Option<Stamp> {
    let date = iso_date(text)?;
    Stamp::at(i64::from(date.year()), i64::from(date.month()), i64::from(date.day()), (23, 59, 59, 999_999), None)
}

/// A date alone as Python's `date.fromisoformat` reads it: `2026-12-01`, `20261201`,
/// `2026-W48-2`; None for a text with a time or no date.
pub fn iso_date(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    if !(7..=10).contains(&bytes.len()) || date_end(bytes)? < bytes.len() {
        return None;
    }
    let (year, month, day) = read_iso_date(bytes, bytes.len())?;
    Stamp::at(i64::from(year), i64::from(month), i64::from(day), (0, 0, 0, 0), None).map(|stamp| stamp.wall.date())
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Where the date ends: 7, 8 or 10 bytes in, by the date's form.
fn date_end(bytes: &[u8]) -> Option<usize> {
    let len = bytes.len();
    if len == 7 {
        return Some(7);
    }
    let at = |index: usize| bytes.get(index).copied().unwrap_or(0);
    if at(4) == b'-' {
        if at(5) != b'W' {
            return Some(10);
        }
        if len < 8 {
            return None;
        }
        if len > 8 && at(8) == b'-' {
            if len == 9 {
                return None;
            }
            if len > 10 && at(10).is_ascii_digit() {
                return Some(8);
            }
            return Some(10);
        }
        return Some(8);
    }
    if at(4) == b'W' {
        let mut index = 7;
        while index < len && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index < 9 {
            return Some(index);
        }
        return Some(if index % 2 == 0 { 7 } else { 8 });
    }
    Some(8)
}

/// `count` ASCII digits at the start of `bytes`, as a number.
fn digits(bytes: &[u8], count: usize) -> Option<(u32, &[u8])> {
    let head = bytes.get(..count)?;
    if !head.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value = head.iter().fold(0u32, |sum, digit| sum * 10 + u32::from(digit - b'0'));
    Some((value, &bytes[count..]))
}

/// Year, month and day of the date part (`end` bytes long).
fn read_iso_date(bytes: &[u8], end: usize) -> Option<(i32, u32, u32)> {
    let (year, rest) = digits(bytes, 4)?;
    let dashed = rest.first() == Some(&b'-');
    let rest = if dashed { &rest[1..] } else { rest };
    if rest.first() == Some(&b'W') {
        let (week, after) = digits(&rest[1..], 2)?;
        let used = bytes.len() - after.len();
        let day = if used < end {
            let after = if dashed {
                if after.first() != Some(&b'-') {
                    return None;
                }
                &after[1..]
            } else {
                after
            };
            digits(after, 1)?.0
        } else {
            1
        };
        let year = i32::try_from(year).ok()?;
        let monday = iso_week_monday(year, week)?;
        if !(1..=7).contains(&day) {
            return None;
        }
        let date = monday + chrono::Duration::days(i64::from(day) - 1);
        return Some((date.year(), date.month(), date.day()));
    }
    let (month, rest) = digits(rest, 2)?;
    let rest = if dashed {
        if rest.first() != Some(&b'-') {
            return None;
        }
        &rest[1..]
    } else {
        rest
    };
    let (day, _) = digits(rest, 2)?;
    Some((i32::try_from(year).ok()?, month, day))
}

/// The Monday of an ISO week (week 53 only in the years that have one).
fn iso_week_monday(year: i32, week: u32) -> Option<NaiveDate> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    if week == 53 {
        let first = NaiveDate::from_ymd_opt(year, 1, 1)?.weekday().num_days_from_monday();
        let leap = NaiveDate::from_ymd_opt(year, 2, 29).is_some();
        if !(first == 3 || (first == 2 && leap)) {
            return None;
        }
    } else if !(1..53).contains(&week) {
        return None;
    }
    let jan4 = NaiveDate::from_ymd_opt(year, 1, 4)?;
    let week1 = jan4 - chrono::Duration::days(i64::from(jan4.weekday().num_days_from_monday()));
    Some(week1 + chrono::Duration::days(7 * (i64::from(week) - 1)))
}

/// Hours, minutes, seconds and a fraction: `HH[:?MM[:?SS[{.,}f+]]]`, up to `end`. The status is
/// whether anything follows the last digit read.
fn read_clock(bytes: &[u8], end: usize) -> Result<(Clock, bool), ()> {
    let mut values = [0u32; 3];
    let mut position = 0;
    let mut separated = true;
    let at = |index: usize| bytes.get(index).copied().unwrap_or(0);
    let mut index = 0;
    loop {
        let (value, _) = digits(&bytes[position.min(bytes.len())..], 2).ok_or(())?;
        values[index] = value;
        position += 2;
        let next = at(position);
        position += 1;
        if index == 0 {
            separated = next == b':';
        }
        if position >= end {
            return Ok(((values[0], values[1], values[2], 0), next != 0));
        } else if separated && next == b':' {
            if index == 2 {
                return Err(());
            }
            index += 1;
            continue;
        } else if next == b'.' || next == b',' {
            if index < 2 {
                return Err(());
            }
            break;
        } else if !separated {
            position -= 1;
        } else {
            return Err(());
        }
        index += 1;
        if index == 3 {
            break;
        }
    }
    let remaining = end.saturating_sub(position);
    let count = remaining.min(6);
    let (mut micro, _) = digits(&bytes[position.min(bytes.len())..], count).ok_or(())?;
    if count == 0 {
        return Err(());
    }
    micro *= 10u32.pow(6 - count as u32);
    position += count;
    while at(position).is_ascii_digit() {
        position += 1;
    }
    Ok(((values[0], values[1], values[2], micro), at(position) != 0))
}

/// The time part: the clock, then `Z` or a `+`/`-` offset.
fn read_iso_time(bytes: &[u8]) -> Option<(Clock, Option<i32>)> {
    let end = bytes.len();
    let zone = bytes.iter().position(|byte| matches!(byte, b'Z' | b'+' | b'-')).unwrap_or(end);
    let (clock, trailing) = read_clock(&bytes[..zone], zone).ok()?;
    if zone == end {
        return (!trailing).then_some((clock, None));
    }
    if bytes[zone] == b'Z' {
        return (zone + 1 == end).then_some((clock, Some(0)));
    }
    let sign = if bytes[zone] == b'-' { -1 } else { 1 };
    let rest = &bytes[zone + 1..];
    let (zone_clock, trailing) = read_clock(rest, rest.len()).ok()?;
    let (hours, minutes, seconds, micro) = zone_clock;
    if hours > 23 || minutes > 59 || seconds > 59 || trailing || micro != 0 {
        return None;
    }
    let offset = i32::try_from(hours * 3600 + minutes * 60 + seconds).ok()?;
    Some((clock, Some(sign * offset)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(text: &str) -> Option<String> {
        read_iso(text).map(|found| found.format("%Y-%m-%dT%H:%M:%S.%f%z"))
    }

    #[test]
    fn iso_forms() {
        assert_eq!(iso("2020-01-31").as_deref(), Some("2020-01-31T00:00:00.000000"));
        assert_eq!(iso("20200131").as_deref(), Some("2020-01-31T00:00:00.000000"));
        assert_eq!(iso("2020-W05-5").as_deref(), Some("2020-01-31T00:00:00.000000"));
        assert_eq!(iso("2020W055").as_deref(), Some("2020-01-31T00:00:00.000000"));
        assert_eq!(iso("2020-01-31T10:30:00.5+01:00").as_deref(), Some("2020-01-31T10:30:00.500000+0100"));
        assert_eq!(iso("2020-01-31 10:30Z").as_deref(), Some("2020-01-31T10:30:00.000000+0000"));
        assert_eq!(iso("2020-01-31T1030").as_deref(), Some("2020-01-31T10:30:00.000000"));
        assert_eq!(iso("2020-01-31T10").as_deref(), Some("2020-01-31T10:00:00.000000"));
        assert_eq!(iso("2020-01-31T24:00").as_deref(), Some("2020-02-01T00:00:00.000000"));
        assert_eq!(iso("2020-01-31T10:00:00.1234567").as_deref(), Some("2020-01-31T10:00:00.123456"));
        assert_eq!(iso("2020-01-31T10:00:00-0530").as_deref(), Some("2020-01-31T10:00:00.000000-0530"));
    }

    #[test]
    fn iso_refusals() {
        for text in [
            "2020-1-31",
            "2020/01/31",
            "2020-01-32",
            "2020-01-31T",
            "2020-01-31T10:3",
            "2020-01-31 garbage",
            "2020-0131",
            "2020-01-31T10:00+1",
            "202",
        ] {
            assert_eq!(iso(text), None, "{text}");
        }
    }

    #[test]
    fn formats() {
        let stamp = Stamp::at(2017, 9, 1, (14, 5, 9, 42), Some(3600)).unwrap();
        assert_eq!(
            stamp.format("%d %B %Y, %a %I:%M %p %z %Z %j"),
            "01 September 2017, Fri 02:05 PM +0100 UTC+01:00 244"
        );
        assert_eq!(Stamp::date(2017, 9, 1).unwrap().format("%Y-%m-%d%z"), "2017-09-01");
    }
}
