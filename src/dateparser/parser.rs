//! The reading of a translated date string (dateparser's `_parser`): its tokens, the numbers and
//! words for the day, month and year in the locale's order, the time of day.

use std::sync::LazyLock;

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use regex::Regex;

/// Why a reading failed.
pub(super) type Failed = ();

const MONTH_NAMES: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const MONTH_ABBREVIATIONS: [&str; 12] =
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAY_NAMES: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const DAY_ABBREVIATIONS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const WEEKDAY_MODIFIERS: [&str; 3] = ["last", "this", "next"];
const RANGE_DASHES: [&str; 2] = ["-", "–"];

/// The fields a format read: a year, month, day, hour, minute, second, microsecond.
#[derive(Clone, Copy, Debug, Default)]
struct Fields {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
    hour: u32,
    minute: u32,
    second: u32,
    microsecond: u32,
    weekday: Option<u32>,
}

/// The pattern Python's `strptime` gives a directive (its month and day names in English, small
/// letters).
fn directive_pattern(directive: char) -> Option<String> {
    let names = |list: &[&str]| {
        let mut sorted: Vec<&str> = list.to_vec();
        sorted.sort_by_key(|name| std::cmp::Reverse(name.len()));
        format!("({})", sorted.join("|"))
    };
    Some(match directive {
        'd' => "(3[0-1]|[1-2]\\d|0[1-9]|[1-9]| [1-9])".to_owned(),
        'f' => "([0-9]{1,6})".to_owned(),
        'H' => "(2[0-3]|[0-1]\\d|\\d)".to_owned(),
        'I' => "(1[0-2]|0[1-9]|[1-9]| [1-9])".to_owned(),
        'm' => "(1[0-2]|0[1-9]|[1-9])".to_owned(),
        'M' => "([0-5]\\d|\\d)".to_owned(),
        'S' => "(6[0-1]|[0-5]\\d|\\d)".to_owned(),
        'y' => "(\\d\\d)".to_owned(),
        'Y' => "(\\d\\d\\d\\d)".to_owned(),
        'B' => names(&MONTH_NAMES),
        'b' => names(&MONTH_ABBREVIATIONS),
        'A' => names(&DAY_NAMES),
        'a' => names(&DAY_ABBREVIATIONS),
        'p' => "(am|pm)".to_owned(),
        _ => return None,
    })
}

/// A format as `strptime` matches it: the pattern, and the directive of each group.
fn compile_format(format: &str) -> (Regex, Vec<char>) {
    let mut pattern = String::from("(?i)^");
    let mut directives = Vec::new();
    let mut chars = format.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let directive = chars.next().unwrap_or('%');
            match directive_pattern(directive) {
                Some(group) => {
                    pattern.push_str(&group);
                    directives.push(directive);
                }
                None => pattern.push_str(&regex::escape(&directive.to_string())),
            }
        } else if ch.is_whitespace() {
            while chars.peek().is_some_and(|next| next.is_whitespace()) {
                chars.next();
            }
            pattern.push_str("\\s+");
        } else {
            pattern.push_str(&regex::escape(&ch.to_string()));
        }
    }
    pattern.push('$');
    (Regex::new(&pattern).expect("a valid format"), directives)
}

/// A strptime format compiled: its pattern and the directives of its groups, in order.
type Compiled = std::sync::Arc<(Regex, Vec<char>)>;

static FORMATS: LazyLock<std::sync::Mutex<Vec<(String, Compiled)>>> =
    LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

fn compiled_format(format: &str) -> std::sync::Arc<(Regex, Vec<char>)> {
    let mut formats = FORMATS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, compiled)) = formats.iter().find(|(known, _)| known == format) {
        return compiled.clone();
    }
    let compiled = std::sync::Arc::new(compile_format(format));
    formats.push((format.to_owned(), compiled.clone()));
    compiled
}

/// The digits of a number in any script as a number.
fn number(text: &str) -> Option<u32> {
    text.trim().chars().try_fold(0u32, |value, ch| {
        let digit = if ch.is_ascii_digit() { ch.to_digit(10) } else { crate::category::decimal_value(ch) }?;
        value.checked_mul(10)?.checked_add(digit)
    })
}

/// Python's `strptime` on the directives dateparser uses, with dateparser's addition: a day
/// without a year gets the current one.
fn strptime(text: &str, format: &str) -> Result<NaiveDateTime, Failed> {
    let (text, format) = if format.contains("%d") && !format.contains("%Y") && !format.contains("%y") {
        (format!("{} {text}", chrono::Local::now().year()), format!("%Y {format}"))
    } else {
        (text.to_owned(), format.to_owned())
    };
    let compiled = compiled_format(&format);
    let (pattern, directives) = (&compiled.0, &compiled.1);
    let captures = pattern.captures(&text).ok_or(())?;
    let mut fields = Fields::default();
    let mut ampm: Option<String> = None;
    let mut hour12: Option<u32> = None;
    for (index, directive) in directives.iter().enumerate() {
        let value = captures.get(index + 1).map_or("", |group| group.as_str());
        match directive {
            'd' => fields.day = number(value),
            'm' => fields.month = number(value),
            'y' => fields.year = number(value).map(|year| year as i32 + if year <= 68 { 2000 } else { 1900 }),
            'Y' => fields.year = number(value).map(|year| year as i32),
            'H' => fields.hour = number(value).ok_or(())?,
            'I' => hour12 = number(value),
            'M' => fields.minute = number(value).ok_or(())?,
            'S' => fields.second = number(value).ok_or(())?,
            'f' => fields.microsecond = format!("{value:0<6}").parse().map_err(|_| ())?,
            'p' => ampm = Some(value.to_lowercase()),
            'B' => {
                fields.month =
                    MONTH_NAMES.iter().position(|name| name.eq_ignore_ascii_case(value)).map(|index| index as u32 + 1)
            }
            'b' => {
                fields.month = MONTH_ABBREVIATIONS
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(value))
                    .map(|index| index as u32 + 1)
            }
            'A' => {
                fields.weekday =
                    DAY_NAMES.iter().position(|name| name.eq_ignore_ascii_case(value)).map(|index| index as u32)
            }
            'a' => {
                fields.weekday =
                    DAY_ABBREVIATIONS.iter().position(|name| name.eq_ignore_ascii_case(value)).map(|index| index as u32)
            }
            _ => {}
        }
    }
    if let Some(hour) = hour12 {
        fields.hour = match ampm.as_deref() {
            Some("pm") if hour != 12 => hour + 12,
            Some("pm") => 12,
            _ if hour == 12 => 0,
            _ => hour,
        };
    }
    let year = fields.year.unwrap_or(1900);
    if !(1..=9999).contains(&year) {
        return Err(());
    }
    let date = NaiveDate::from_ymd_opt(year, fields.month.unwrap_or(1), fields.day.unwrap_or(1)).ok_or(())?;
    let time = NaiveTime::from_hms_micro_opt(fields.hour, fields.minute, fields.second, fields.microsecond).ok_or(())?;
    Ok(NaiveDateTime::new(date, time))
}

const TIME_DIRECTIVES: [&str; 8] =
    ["%H:%M:%S", "%I:%M:%S %p", "%H:%M", "%I:%M %p", "%I %p", "%H:%M:%S.%f", "%I:%M:%S.%f %p", "%H:%M %p"];

/// A time of day in one of the forms dateparser reads.
fn parse_time(text: &str) -> Result<NaiveTime, Failed> {
    let text = super::locale::strip(text);
    TIME_DIRECTIVES.iter().find_map(|directive| strptime(text, directive).ok()).map(|found| found.time()).ok_or(())
}

/// The tokens of a string: runs of ASCII digits (and `:`), of ASCII letters, of the rest.
pub(super) fn tokenize(text: &str) -> Vec<(String, u8)> {
    let kind = |ch: char| {
        if ch.is_ascii_digit() || ch == ':' {
            0
        } else if ch.is_ascii_alphabetic() {
            1
        } else {
            2
        }
    };
    let switches = |current: char, next: char| match kind(current) {
        0 => kind(next) != 0,
        1 => kind(next) != 1,
        _ => kind(next) != 2,
    };
    let mut tokens = Vec::new();
    let mut token = String::new();
    for ch in text.chars() {
        if let Some(last) = token.chars().next_back()
            && switches(last, ch)
        {
            let kind_of = kind(last);
            tokens.push((std::mem::take(&mut token), kind_of));
        }
        token.push(ch);
    }
    if let Some(last) = token.chars().next_back() {
        tokens.push((token, kind(last)));
    }
    tokens
}

/// A part of the date a number may be, with its directives.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Day,
    Month,
    Year,
}

impl Part {
    fn directives(self) -> &'static [&'static str] {
        match self {
            Part::Day => &["%d"],
            Part::Month => &["%m"],
            Part::Year => &["%y", "%Y"],
        }
    }

    fn of(date: &NaiveDateTime, part: Part) -> i64 {
        match part {
            Part::Day => i64::from(date.day()),
            Part::Month => i64::from(date.month()),
            Part::Year => i64::from(date.year()),
        }
    }
}

fn order_of(date_order: &str) -> [Part; 3] {
    match date_order {
        "DMY" => [Part::Day, Part::Month, Part::Year],
        "DYM" => [Part::Day, Part::Year, Part::Month],
        "MYD" => [Part::Month, Part::Year, Part::Day],
        "YDM" => [Part::Year, Part::Day, Part::Month],
        "YMD" => [Part::Year, Part::Month, Part::Day],
        _ => [Part::Month, Part::Day, Part::Year],
    }
}

/// What the reading found.
struct Reading {
    tokens: Vec<(String, u8)>,
    day: Option<i64>,
    month: Option<i64>,
    year: Option<i64>,
    time: Option<String>,
    token_day: Option<(String, u8)>,
    token_month: Option<(String, u8)>,
    token_year: Option<(String, u8)>,
    weekday: bool,
    /// The year was one of the numbers left over: dateparser keeps its token as a bare string,
    /// whose first character its two-digit check then looks at.
    year_left_over: bool,
    unset: Vec<(String, u8)>,
    auto_order: Vec<Part>,
    order: [Part; 3],
}

impl Reading {
    fn get(&self, part: Part) -> Option<i64> {
        match part {
            Part::Day => self.day,
            Part::Month => self.month,
            Part::Year => self.year,
        }
    }

    fn set(&mut self, part: Part, value: i64) {
        match part {
            Part::Day => self.day = Some(value),
            Part::Month => self.month = Some(value),
            Part::Year => self.year = Some(value),
        }
    }

    fn token(&self, part: Part) -> Option<&(String, u8)> {
        match part {
            Part::Day => self.token_day.as_ref(),
            Part::Month => self.token_month.as_ref(),
            Part::Year => self.token_year.as_ref(),
        }
    }

    fn set_token(&mut self, part: Part, token: (String, u8)) {
        match part {
            Part::Day => self.token_day = Some(token),
            Part::Month => self.token_month = Some(token),
            Part::Year => self.token_year = Some(token),
        }
    }

    /// Whether `first`, a dash and `last` follow one another, alone (a range like "12-14").
    fn is_range(&self, first: &str, last: &str) -> bool {
        let is_dash = |index: isize| {
            index >= 0
                && (index as usize) < self.tokens.len()
                && RANGE_DASHES.contains(&self.tokens[index as usize].0.trim_start_matches('.'))
        };
        (0..self.tokens.len().saturating_sub(2)).any(|index| {
            let signed = index as isize;
            self.tokens[index].0 == first
                && is_dash(signed + 1)
                && self.tokens[index + 2].0 == last
                && !is_dash(signed - 1)
                && !is_dash(signed + 3)
        })
    }

    fn set_and_return(
        &mut self,
        token: &str,
        kind: u8,
        part: Part,
        date: &NaiveDateTime,
        skip_order: bool,
    ) -> Vec<(Part, i64)> {
        if !skip_order {
            self.auto_order.push(part);
        }
        self.set_token(part, (token.to_owned(), kind));
        vec![(part, Part::of(date, part))]
    }

    fn parse_number(&mut self, token: &str, skip_component: Option<Part>) -> Result<Vec<(Part, i64)>, Failed> {
        let kind = 0;
        let mut order: Vec<Part> = self.order.to_vec();
        if skip_component == Some(Part::Year)
            && self.day.is_none()
            && self.month.is_none()
            && self.order[0] != Part::Year
        {
            // the string starts with a four-digit year: month and day follow
            order = vec![Part::Month, Part::Day, Part::Year];
        }
        let position = self.order.iter().position(|part| *part == Part::Year).unwrap_or(2);
        let year_passed = self.order[position + 1..].iter().any(|part| self.get(*part).is_some());
        let try_directives =
            |reading: &mut Reading, skip_directive: Option<&str>| -> Result<Vec<(Part, i64)>, Failed> {
                for part in &order {
                    if skip_component == Some(*part) {
                        continue;
                    }
                    for directive in part.directives() {
                        if Some(*directive) == skip_directive {
                            continue;
                        }
                        let Ok(mut date) = strptime(token, directive) else { continue };
                        if reading.get(*part).is_none() {
                            return Ok(reading.set_and_return(token, kind, *part, &date, false));
                        }
                        if let Some((previous, previous_kind)) = reading.token(*part).cloned()
                            && previous_kind == kind
                        {
                            match strptime(&previous, directive) {
                                Ok(found) => date = found,
                                Err(()) => {
                                    reading.unset.push((previous, previous_kind));
                                    return Ok(reading.set_and_return(token, kind, *part, &date, false));
                                }
                            }
                        }
                        let _ = date;
                    }
                }
                Err(())
            };
        if year_passed && let Ok(found) = try_directives(self, Some("%y")) {
            return Ok(found);
        }
        try_directives(self, None)
    }

    fn parse_alpha(&mut self, token: &str, skip_component: Option<&str>) -> Result<Vec<(Part, i64)>, Failed> {
        let kind = 1;
        if skip_component != Some("weekday") {
            for directive in ["%A", "%a"] {
                // a second weekday cannot be read
                if strptime(token, directive).is_ok() && !self.weekday {
                    self.weekday = true;
                    return Ok(Vec::new());
                }
            }
        }
        if skip_component != Some("month") {
            for directive in ["%B", "%b"] {
                let Ok(date) = strptime(token, directive) else { continue };
                let Some(previous) = self.month else {
                    return Ok(self.set_and_return(token, kind, Part::Month, &date, true));
                };
                let range = match (&self.token_month, &self.token_day) {
                    (Some(month), Some(day)) => self.is_range(&month.0, &day.0),
                    _ => false,
                };
                if self.day.is_none() || range {
                    // the number read as the month becomes the day; without a number read as
                    // the month (a month name), the next directive is tried
                    if self.day.is_some() {
                        let Some(index) = self.auto_order.iter().position(|part| *part == Part::Day) else { continue };
                        self.auto_order.remove(index);
                    }
                    let Some(index) = self.auto_order.iter().position(|part| *part == Part::Month) else { continue };
                    self.auto_order[index] = Part::Day;
                    self.token_day = self.token_month.take();
                    self.token_month = Some((token.to_owned(), kind));
                    return Ok(vec![(Part::Month, i64::from(date.month())), (Part::Day, previous)]);
                }
            }
        }
        Err(())
    }
}

/// The date of a translated string in the date order, with everything strict parsing asks for (a
/// day, a month and a year); `now` is the time the string's zone has now.
pub(super) fn parse_absolute(text: &str, date_order: &str, now: NaiveDateTime) -> Result<NaiveDateTime, Failed> {
    let tokens: Vec<(String, u8)> =
        tokenize(text).into_iter().map(|(token, kind)| (super::locale::strip(&token).to_owned(), kind)).collect();
    let mut filtered: Vec<(String, u8, usize)> = tokens
        .iter()
        .enumerate()
        .filter(|(_, (_, kind))| *kind <= 1)
        .map(|(index, (token, kind))| (token.clone(), *kind, index))
        .collect();
    // a meridian before a time (Chinese 下午 02:26) moves after it
    for index in 0..filtered.len().saturating_sub(1) {
        let preceding = if index > 0 { filtered[index - 1].0.clone() } else { String::new() };
        if matches!(filtered[index].0.as_str(), "am" | "pm")
            && filtered[index + 1].0.contains(':')
            && !preceding.contains(':')
        {
            filtered.swap(index, index + 1);
        }
    }
    let mut reading = Reading {
        tokens: tokens.clone(),
        day: None,
        month: None,
        year: None,
        time: None,
        token_day: None,
        token_month: None,
        token_year: None,
        weekday: false,
        year_left_over: false,
        unset: Vec::new(),
        auto_order: Vec::new(),
        order: order_of(date_order),
    };
    let mut numbers: Vec<&str> = filtered
        .iter()
        .filter(|(token, kind, _)| *kind == 0 && super::locale::is_digits(token))
        .map(|(token, _, _)| token.as_str())
        .collect();
    numbers.sort_by_key(|token| token.chars().count());
    if !filtered.iter().any(|(_, kind, _)| *kind == 1)
        && numbers.len() == 2
        && numbers[0].chars().count() <= 2
        && numbers[1].chars().count() == 4
    {
        // a year and one other number ("05/2020"): that one is the month
        reading.order = [Part::Month, Part::Day, Part::Year];
    }
    let mut skip_index: Vec<usize> = Vec::new();
    let mut skip_component: Option<Part> = None;
    let mut weekday_modifier: Option<String> = None;
    let mut nothing_to_parse = true;
    for index in 0..filtered.len() {
        if skip_index.contains(&index) {
            continue;
        }
        let (mut token, kind, original_index) = filtered[index].clone();
        if matches!(token.as_str(), "t" | "year" | "hour" | "minute") {
            continue;
        }
        nothing_to_parse = false;
        if WEEKDAY_MODIFIERS.contains(&token.as_str()) {
            if weekday_modifier.is_some() {
                return Err(());
            }
            weekday_modifier = Some(token);
            continue;
        }
        if reading.time.is_none() {
            let mut meridian_index = index + 1;
            // hours and minutes separated by a period: 13.20
            let before_period = tokens.get(original_index + 1).is_some_and(|(next, _)| next == ".");
            let after_period =
                original_index != 0 && tokens.get(original_index - 1).is_some_and(|(previous, _)| previous == ".");
            if before_period
                && !after_period
                && let Some((next_token, _, next_original)) = filtered.get(index + 1).cloned()
            {
                let next_is_last = index + 1 == filtered.len() - 1;
                // past the last token, Python's lookup fails and nothing changes
                if next_is_last || tokens.get(next_original + 1).is_some_and(|(after, _)| after != ".") {
                    let joined = format!("{token}:{next_token}");
                    static HOUR_MINUTE: LazyLock<Regex> = LazyLock::new(|| {
                        Regex::new(r"^([0-9]|0[0-9]|1[0-9]|2[0-3]):[0-5][0-9]$").expect("a valid pattern")
                    });
                    if HOUR_MINUTE.is_match(&joined) {
                        token = joined;
                        skip_index.push(index + 1);
                        meridian_index += 1;
                    }
                }
            }
            static MICROSECOND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,6}").expect("a valid pattern"));
            let microsecond: Option<String> = (|| {
                let next = filtered.get(index + 1)?;
                let found = MICROSECOND.find(&next.0)?.as_str().to_owned();
                token.find(':')?;
                let position = tokens.iter().position(|(known, kind)| *known == token && *kind == 0)?;
                tokens.get(position + 1)?.0.find('.')?;
                Some(found)
            })();
            if microsecond.is_some() {
                meridian_index += 1;
            }
            static MERIDIAN: LazyLock<Regex> = LazyLock::new(|| Regex::new("am|pm").expect("a valid pattern"));
            let meridian = filtered
                .get(meridian_index)
                .and_then(|(next, _, _)| MERIDIAN.find(next))
                .map(|found| found.as_str().to_owned());
            if token.contains(':') || meridian.is_some() || microsecond.is_some() {
                let time = match (&meridian, &microsecond) {
                    (Some(meridian), None) => {
                        skip_index.push(meridian_index);
                        format!("{token} {meridian}")
                    }
                    (None, Some(microsecond)) => {
                        skip_index.push(index + 1);
                        format!("{token}.{microsecond}")
                    }
                    (Some(meridian), Some(microsecond)) => {
                        skip_index.push(index + 1);
                        skip_index.push(meridian_index);
                        format!("{token}.{microsecond} {meridian}")
                    }
                    (None, None) => token.clone(),
                };
                reading.time = Some(time);
                continue;
            }
        }
        let results = if kind == 0 {
            reading.parse_number(&token, skip_component)?
        } else {
            reading.parse_alpha(&token, None)?
        };
        for (part, value) in results {
            if token.chars().count() == 4 && part == Part::Year {
                skip_component = Some(Part::Year);
            }
            reading.set(part, value);
        }
    }
    if nothing_to_parse {
        return Err(());
    }
    let unknown: Vec<Part> =
        [Part::Year, Part::Month, Part::Day].into_iter().filter(|part| reading.get(*part).is_none()).collect();
    let unset: Vec<(String, u8)> = reading
        .unset
        .iter()
        .filter(|(token, _)| !reading.token_day.as_ref().is_some_and(|(day, _)| reading.is_range(day, token)))
        .cloned()
        .collect();
    if unset.len() > unknown.len() {
        return Err(());
    }
    for part in unknown {
        for (token, kind) in &unset {
            if *kind == 0 {
                let value = super::locale::is_digits(token).then(|| number(token)).flatten().ok_or(())?;
                reading.set_token(part, (token.clone(), *kind));
                reading.set(part, i64::from(value));
                if part == Part::Year {
                    reading.year_left_over = true;
                }
            }
        }
    }
    // strict parsing: a day, a month and a year
    let (Some(day), Some(month), Some(year)) = (reading.day, reading.month, reading.year) else { return Err(()) };
    if day == 0 || month == 0 || !(1..=9999).contains(&year) {
        return Err(());
    }
    let time = match &reading.time {
        Some(text) => parse_time(text)?,
        None => NaiveTime::MIN,
    };
    let date = NaiveDate::from_ymd_opt(
        i32::try_from(year).map_err(|_| ())?,
        u32::try_from(month).map_err(|_| ())?,
        u32::try_from(day).map_err(|_| ())?,
    )
    .ok_or(())?;
    let mut found = NaiveDateTime::new(date, time);
    if weekday_modifier.is_some() && !(reading.weekday && reading.token_day.is_some()) {
        return Err(());
    }
    // a two-digit year in the future is a past one
    if !reading.year_left_over
        && reading.token_year.as_ref().is_some_and(|(token, _)| token.chars().count() == 2)
        && now < found
    {
        found = found.with_year(found.year() - 100).ok_or(())?;
    }
    Ok(found)
}
