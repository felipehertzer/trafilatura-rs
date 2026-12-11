//! dateparser 1.5.1, as htmldate uses it: a date in a short string, in any of the 205 languages
//! and regions dateparser knows, read as an absolute date with a day, a month and a year (strict
//! parsing), words normalized, the locale's date order, a two-digit year in the past.
//!
//! The languages are tried in dateparser's order; the first one whose words make up the whole
//! string and whose reading of it gives a date wins. A time zone in the string is read and set
//! aside, as dateparser does with htmldate's settings: the date is the one written.
//!
//! The locales' words and rules come from dateparser's data (`data/dateparser.json.zst`, exported
//! from dateparser 1.5.1). Not ported: what htmldate's settings leave unused (relative dates such
//! as "3 days ago", timestamps, date formats given by the caller, search in longer texts,
//! language detection by a model, dates without a day, a month or a year).

mod locale;
mod parser;
mod timezone;

use std::collections::HashSet;
use std::io::Read;
use std::sync::LazyLock;

use chrono::{Datelike, NaiveDateTime, Utc};
use fancy_regex::Regex as FancyRegex;
use serde_json::{Map, Value};

use locale::{Locale, VARIANT_LETTERS, fancy, sub};

/// dateparser's data: the locales in the order it tries them, and the time zones.
/// A locale's name, its data, and its language's data when it is a regional variant.
type LocaleData = (String, Map<String, Value>, Option<Map<String, Value>>);

pub(crate) struct Data {
    locales: Vec<LocaleData>,
    timezones: Vec<Map<String, Value>>,
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let compressed = include_bytes!("../../data/dateparser.json.zst");
    let mut text = String::new();
    ruzstd::decoding::StreamingDecoder::new(&compressed[..])
        .expect("the dateparser data")
        .read_to_string(&mut text)
        .expect("the dateparser data");
    let root: Value = serde_json::from_str(&text).expect("the dateparser data");
    let locales = root["locales"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            (
                entry["shortname"].as_str().unwrap_or_default().to_owned(),
                entry["info"].as_object().cloned().unwrap_or_default(),
                entry.get("native_info").and_then(Value::as_object).cloned(),
            )
        })
        .collect();
    let timezones = root["timezones"].as_array().into_iter().flatten().filter_map(Value::as_object).cloned().collect();
    Data { locales, timezones }
});

fn data() -> &'static Data {
    &DATA
}

static LOCALES: LazyLock<Vec<Locale>> = LazyLock::new(|| {
    data().locales.iter().map(|(shortname, info, native)| Locale::new(shortname, info, native.as_ref())).collect()
});

/// The month names of every locale, folded as htmldate folds them (Turkish dotless i as i, small
/// letters), the words of three letters or more.
pub fn month_words() -> &'static HashSet<String> {
    static WORDS: LazyLock<HashSet<String>> = LazyLock::new(|| {
        let word = crate::pattern::Pattern::whole(r"[^\W\d_]{3,}", false);
        let months = &locale::KNOWN_WORD_TOKENS[7..19];
        data()
            .locales
            .iter()
            .flat_map(|(_, info, _)| months.iter().filter_map(move |key| info.get(*key)))
            .flat_map(|names| names.as_array().into_iter().flatten().filter_map(Value::as_str))
            .filter(|name| word.is_match(name))
            .map(fold_month_name)
            .collect()
    });
    &WORDS
}

/// A month name folded as htmldate folds it: the Turkish dotless i is an i, letters small.
pub fn fold_month_name(token: &str) -> String {
    token.replace(['ı', 'İ'], "i").to_lowercase()
}

static ROMAN_YEAR: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(r"\bM{1,3}(?:CM|CD|D?C{0,4})(?:XC|XL|L?X{0,4})(?:IX|IV|V?I{0,4})\b").expect("a valid pattern")
});
static COPYRIGHT: LazyLock<FancyRegex> =
    LazyLock::new(|| fancy(r"(?i)(?:©|\(c\)|\bcopyright)\s*$").expect("a valid pattern"));

fn compiled(pattern: &str) -> FancyRegex {
    fancy(pattern).expect("a valid pattern")
}

/// A Roman numeral's value.
fn roman_to_int(numeral: &str) -> i64 {
    let value = |ch: char| match ch {
        'M' => 1000,
        'D' => 500,
        'C' => 100,
        'L' => 50,
        'X' => 10,
        'V' => 5,
        _ => 1,
    };
    let values: Vec<i64> = numeral.chars().map(value).collect();
    values
        .iter()
        .enumerate()
        .map(|(index, value)| if values.get(index + 1).is_some_and(|next| value < next) { -value } else { *value })
        .sum()
}

/// A Roman numeral short enough to be more often an abbreviation (MCC, MMDC; not MD or MC).
fn is_short_roman_year(numeral: &str) -> bool {
    (3..5).contains(&numeral.chars().count()) && !numeral.starts_with("MMM")
}

/// The string as dateparser cleans it: separators and look-alike characters made plain, spaces
/// single, periods after letters dropped, long Roman years (or short ones after a copyright mark)
/// as digits.
fn sanitize_date(text: &str) -> String {
    static SKIP: LazyLock<FancyRegex> =
        LazyLock::new(|| compiled("(?m)\t|\n|\r|\u{bb}|,\\s\u{0432}\\b|\u{200e}|\u{b7}|\u{200f}|\u{064e}|\u{064f}"));
    static RUSSIAN: LazyLock<FancyRegex> = LazyLock::new(|| compiled("(?i)([\\W\\d])\u{0433}\\."));
    static CROATIAN: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"(?i)(?<!\d)(\d+)\.\s?(\d+)\.\s?(\d+)\.( u)?"));
    static SPACES: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"\s+"));
    static TRIM_SPACES: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"^\s+(\S.*?)\s+$"));
    static PERIOD: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"(?<=[^0-9\s])\."));
    static FOUR_DIGITS: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"\d{4}"));
    static DECIMAL_COMMA: LazyLock<FancyRegex> =
        LazyLock::new(|| compiled(r"(?i)(?<=\d:\d{2}:\d{2}),(?=(\d{3,})(\s*[ap]\.?m\b)?)"));
    static ON: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"^.*?on:\s+(.*)"));
    const APOSTROPHES: [char; 9] =
        ['\u{2019}', '\u{02bc}', '\u{02bb}', '\u{055a}', '\u{a78c}', '\u{2032}', '\u{2035}', '\u{02b9}', '\u{ff07}'];
    const DASHES: [char; 30] = [
        '\u{058a}',
        '\u{05be}',
        '\u{1400}',
        '\u{1806}',
        '\u{2010}',
        '\u{2011}',
        '\u{2012}',
        '\u{2013}',
        '\u{2014}',
        '\u{2015}',
        '\u{2053}',
        '\u{207b}',
        '\u{208b}',
        '\u{2212}',
        '\u{2e17}',
        '\u{2e1a}',
        '\u{2e3a}',
        '\u{2e3b}',
        '\u{2e40}',
        '\u{2e5d}',
        '\u{301c}',
        '\u{3030}',
        '\u{30a0}',
        '\u{fe31}',
        '\u{fe32}',
        '\u{fe58}',
        '\u{fe63}',
        '\u{ff0d}',
        '\u{10d6e}',
        '\u{10ead}',
    ];
    let text = sub(&SKIP, " ", text);
    let text = sub(&RUSSIAN, r"\1 ", &text);
    let text = sub(&CROATIAN, r"\1.\2.\3 ", &text);
    let text = text.replace('\u{a0}', " ");
    let text = sub(&SPACES, " ", &text);
    let text = sub(&TRIM_SPACES, r"\1", &text);
    let text = sub(&PERIOD, "", &text);
    let text = roman_years_to_digits(&text);
    let year_end = FOUR_DIGITS.find(&text).ok().flatten().map_or(text.len(), |found| found.end());
    let text = decimal_commas(&text, &DECIMAL_COMMA, year_end);
    let text = sub(&ON, r"\1", &text);
    let text = text.trim_end_matches(':');
    let text: String = text
        .chars()
        .map(|ch| {
            if APOSTROPHES.contains(&ch) {
                '\''
            } else if DASHES.contains(&ch) {
                '-'
            } else {
                ch
            }
        })
        .collect();
    locale::strip(&text).to_owned()
}

/// Long Roman numerals, or short ones after a copyright mark, written as years in digits.
fn roman_years_to_digits(text: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    let mut position = 0;
    while position < text.len() {
        let Ok(Some(found)) = ROMAN_YEAR.find_from_pos(text, position) else { break };
        let numeral = found.as_str();
        out.push_str(&text[last..found.start()]);
        // the ten characters before the numeral, for a copyright mark
        let window = text[..found.start()].char_indices().rev().nth(9).map_or(0, |(index, _)| index);
        let after_copyright = COPYRIGHT.captures_from_pos(&text[..found.start()], window).ok().flatten().is_some();
        if numeral.chars().count() >= 5 || (is_short_roman_year(numeral) && after_copyright) {
            out.push_str(&roman_to_int(numeral).to_string());
        } else {
            out.push_str(numeral);
        }
        last = found.end();
        position = if found.end() > found.start() {
            found.end()
        } else {
            found.end() + text[found.end()..].chars().next().map_or(1, char::len_utf8)
        };
    }
    out.push_str(&text[last.min(text.len())..]);
    out
}

/// A comma before the fraction of a second as a point, unless four digits after it are the year.
fn decimal_commas(text: &str, pattern: &FancyRegex, year_end: usize) -> String {
    let mut out = String::new();
    let mut last = 0;
    let mut position = 0;
    while position < text.len() {
        let Ok(Some(captures)) = pattern.captures_from_pos(text, position) else { break };
        let whole = captures.get(0).expect("the whole match");
        out.push_str(&text[last..whole.start()]);
        let digits = captures.get(1).map_or(0, |group| group.as_str().chars().count());
        let meridian = captures.get(2).is_some_and(|group| !group.as_str().is_empty());
        out.push_str(if digits == 4 && !meridian && year_end > whole.start() { "," } else { "." });
        last = whole.end();
        position = whole.end().max(whole.start() + 1);
    }
    out.push_str(&text[last..]);
    out
}

/// A calendar quarter ("2021-Q1") as the month of it the current month (the base's) falls on.
fn replace_quarter(text: &str, base: Option<NaiveDateTime>) -> Option<String> {
    static QUARTER: LazyLock<FancyRegex> = LazyLock::new(|| {
        compiled(
            r"(?i)^\s*(?:(?P<year>(?:19|20)\d\d)[-\s]?Q0?(?P<quarter>[1-4])|Q0?(?P<quarter2>[1-4])[-\s]?(?P<year2>(?:19|20)\d\d))\s*\z",
        )
    });
    let captures = QUARTER.captures(text).ok().flatten()?;
    let year = captures.name("year").or_else(|| captures.name("year2"))?.as_str();
    let quarter: u32 = captures.name("quarter").or_else(|| captures.name("quarter2"))?.as_str().parse().ok()?;
    let month = base.map_or_else(|| chrono::Local::now().month(), |base| base.month());
    let offset = (month - 1) % 3;
    Some(format!("{year}-{:02}", 3 * quarter - 2 + offset))
}

/// A part of the day ("evening") replaced with a time: the hour before it made a time ("8 in the
/// evening"), else the part's own time (6 pm for the evening) unless the string has a time.
fn replace_part_of_day(translated: &str) -> String {
    static PART: LazyLock<FancyRegex> =
        LazyLock::new(|| compiled(r"(?<!\S)(early_morning|morning|afternoon|evening|night)(?!\S)"));
    static TIME: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"\d\s*(?::|(?:am|pm)(?!\S))"));
    static TRAILING_NUMBER: LazyLock<FancyRegex> = LazyLock::new(|| {
        compiled(
            r"(?<![\d:/.-])(?P<month>(?<!\d\s*)(?:january|february|march|april|may|june|july|august|september|october|november|december)\s+)?(?P<hour>\d{1,2})(?P<minutes>:\d{2})?\s*$",
        )
    });
    let Ok(Some(found)) = PART.captures(translated) else { return translated.to_owned() };
    let whole = found.get(0).expect("the whole match");
    let part = &found[1];
    let (before, after) = (&translated[..whole.start()], &translated[whole.end()..]);
    if let Ok(Some(number)) = TRAILING_NUMBER.captures(before)
        && number.name("month").is_none()
    {
        let Some(hour) = number.name("hour").and_then(|hour| hour.as_str().parse::<u32>().ok()) else {
            return translated.to_owned();
        };
        if hour > 12 {
            return translated.to_owned();
        }
        let meridian = match part {
            "early_morning" | "morning" => "am",
            "night" if !(6..=11).contains(&hour) => "am",
            _ => "pm",
        };
        let minutes = number.name("minutes").map_or(":00", |minutes| minutes.as_str());
        let start = number.get(0).expect("the whole match").start();
        return format!("{}{hour}{minutes} {meridian} {after}", &before[..start]);
    }
    let rest = format!("{before} {after}");
    if locale::strip(&rest).is_empty() {
        return translated.to_owned();
    }
    if TIME.is_match(&rest).unwrap_or(false) {
        return rest;
    }
    let time = match part {
        "early_morning" => "03:00:00",
        "morning" => "09:00:00",
        "afternoon" => "15:00:00",
        "evening" => "18:00:00",
        _ => "20:00:00",
    };
    format!("{rest} {time}")
}

/// The date of a translated string in the date order (dateparser's `date_parser` with the
/// absolute parser): braces dropped, the time zone set aside. Missing parts and the preference for
/// past dates are read against the base, else against the clock.
fn parse_translated(text: &str, date_order: &str, base: Option<NaiveDateTime>) -> Option<NaiveDateTime> {
    static BRACES: LazyLock<FancyRegex> = LazyLock::new(|| compiled(r"[{}()<>\[\]]+"));
    if locale::strip(text).is_empty() {
        return None;
    }
    let text = sub(&BRACES, "", text);
    let (text, zone) = timezone::pop_tz_offset(&text);
    let now = match (base, &zone) {
        (Some(base), _) => base,
        (None, Some(zone)) => Utc::now().naive_utc() + chrono::Duration::seconds(zone.offset),
        (None, None) => chrono::Local::now().naive_local(),
    };
    parser::parse_absolute(&text, date_order, now).ok()
}

/// A locale's reading of the string, or of its readings with words of several meanings
/// (`alternatives`); a translation that failed with another locale is not tried again.
fn parse_with_locale(
    locale: &Locale,
    text: &str,
    alternatives: bool,
    failed: &mut HashSet<(String, String)>,
    base: Option<NaiveDateTime>,
) -> Option<NaiveDateTime> {
    let date_order = locale.date_order.clone().unwrap_or_else(|| "MDY".to_owned());
    let attempt = |alternative: usize, failed: &mut HashSet<(String, String)>| -> Result<Option<NaiveDateTime>, ()> {
        let translated = replace_part_of_day(&locale.translate(text, alternative).ok_or(())?);
        let key = (translated.clone(), date_order.clone());
        if !failed.is_empty() && failed.contains(&key) {
            return Ok(None);
        }
        let found = parse_translated(&translated, &date_order, base);
        if found.is_none() {
            failed.insert(key);
        }
        Ok(found)
    };
    if !alternatives {
        return attempt(0, failed).ok().flatten();
    }
    for alternative in 1.. {
        match attempt(alternative, failed) {
            Err(()) => return None,
            Ok(Some(found)) => return Some(found),
            Ok(None) => {}
        }
    }
    None
}

/// The locales that apply to the string, in dateparser's order: those whose words make it up
/// (or its version without a time zone); for a string without letters, one by date order; the
/// locales with letter variants again, reading them, when the string holds one.
fn applicable_locales(text: &str) -> impl Iterator<Item = &'static Locale> + '_ {
    let mut stripped: Option<Option<String>> = None;
    let letter_free = !text.chars().any(crate::category::is_alpha);
    let variants = text.contains(VARIANT_LETTERS);
    let mut orders: HashSet<Option<String>> = HashSet::new();
    let mut yielded: HashSet<usize> = HashSet::new();
    let candidates = LOCALES.iter().enumerate().map(|(index, locale)| (index, locale, locale.applicability())).chain(
        LOCALES
            .iter()
            .enumerate()
            .filter(move |(_, locale)| variants && locale.translates_letters())
            .map(|(index, locale)| (index, locale, locale)),
    );
    candidates.filter_map(move |(index, locale, applicability)| {
        if yielded.contains(&index) || (letter_free && orders.contains(&locale.date_order)) {
            return None;
        }
        let applies = applicability.is_applicable(text)
            || stripped
                .get_or_insert_with(|| {
                    let (without, _) = timezone::pop_tz_offset(text);
                    (without != text).then_some(without)
                })
                .as_deref()
                .is_some_and(|without| applicability.is_applicable(without));
        if !applies {
            return None;
        }
        orders.insert(locale.date_order.clone());
        yielded.insert(index);
        Some(locale)
    })
}

/// The date and time dateparser reads in a string with htmldate's settings, or None.
pub fn parse(text: &str) -> Option<NaiveDateTime> {
    parse_relative_to(text, None)
}

/// [`parse`] with a relative base (dateparser's `RELATIVE_BASE`): the time that a date without a
/// year, a two-digit year or a quarter is read against, instead of the clock.
pub fn parse_relative_to(text: &str, base: Option<NaiveDateTime>) -> Option<NaiveDateTime> {
    let text = sanitize_date(text);
    let text = replace_quarter(&text, base).unwrap_or(text);
    let mut failed: HashSet<(String, String)> = HashSet::new();
    let mut tried: Vec<&Locale> = Vec::new();
    for locale in applicable_locales(&text) {
        tried.push(locale);
        if let Some(found) = parse_with_locale(locale, &text, false, &mut failed, base) {
            return Some(found);
        }
    }
    // the other meanings of words with several, once no locale reads the string with the first
    for locale in tried {
        if let Some(found) = parse_with_locale(locale, &text, true, &mut failed, base) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests;
