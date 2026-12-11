//! Reading a date out of a short text, a URL, JSON-LD and the page's own wording.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{Datelike, Timelike};

use super::Settings;
use super::stamp::{Stamp, read_iso};
use super::validators::{convert_ymd, correct_year, in_range, is_valid_ymd, validate_and_convert};
use crate::pattern::Pattern;
use crate::tree::{Dom, Node};

pub(super) const DAY_RE: &str = "[0-3]?[0-9]";
pub(super) const MONTH_RE: &str = "[0-1]?[0-9]";
pub(super) const YEAR_RE: &str = "(?:199[0-9]|20[0-3][0-9])";
/// A time of day and an offset after a date: `T08:37:00+05:30`.
pub(super) const TIME_TZ_RE: &str = r"[T ][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:?[0-9]{2})?";

/// Texts are read up to this length (in characters).
pub(super) const MAX_SEGMENT_LEN: usize = 52;

static YMD_NO_SEP_PATTERN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\b([0-9]{8})\b"));
/// Year-month-day (groups 1 to 3) or day-month-year (groups 4 to 6).
pub(super) static YMD_PATTERN: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(&format!(
        r"(?:[^0-9]|^)(?:({YEAR_RE})[\-/.]({MONTH_RE})[\-/.]({DAY_RE})|({DAY_RE})[\-/.]({MONTH_RE})[\-/.]([0-9]{{2,4}}))(?:[^0-9]|$)"
    ))
});
/// Year-month (groups 1, 2) or month-year (groups 3, 4), not the start or the end of a full date:
/// "2026-09" in "2026-09-27" or "09-2026" in "27-09-2026" would make a rejected day the first of
/// its month.
static YM_PATTERN: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(&format!(
        r"(?:[^0-9]|^)(?:({YEAR_RE})[\-/.]({MONTH_RE})(?![\-/.][0-9])|(?<![0-9][\-/.])({MONTH_RE})[\-/.]({YEAR_RE}))(?:[^0-9]|$)"
    ))
});
/// A word from its start: the month names decide.
const MONTH_WORD: &str = r"(?<![^\W\d_])[^\W\d_]{3,}";
/// Month day, year (groups 1 to 3) or day month year (groups 4 to 6).
static LONG_TEXT_PATTERN: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(&format!(
        r"({MONTH_WORD})\s({DAY_RE})(?:st|nd|rd|th)?,? ({YEAR_RE})|({DAY_RE})(?:st|nd|rd|th|\.)? (?:of )?({MONTH_WORD})[,.]? ({YEAR_RE})"
    ))
});
static COMPLETE_URL: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(&format!(r"[^0-9]({YEAR_RE})[/_-]({MONTH_RE})[/_-]({DAY_RE})(?:[^0-9]|$)")));
static JSON_MODIFIED: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(&format!(r#""dateModified": ?"({YEAR_RE}-{MONTH_RE}-{DAY_RE})({TIME_TZ_RE})?"#))
});
static JSON_PUBLISHED: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(&format!(r#""datePublished": ?"({YEAR_RE}-{MONTH_RE}-{DAY_RE})({TIME_TZ_RE})?"#))
});

/// English, French, German, Indonesian and Turkish month names.
const MONTHS: [&[&str]; 12] = [
    &["jan", "januar", "jänner", "january", "januari", "janvier", "ocak", "oca"],
    &["feb", "februar", "feber", "february", "februari", "février", "şubat", "şub"],
    &["mar", "mär", "märz", "march", "maret", "mart", "mars"],
    &["apr", "april", "avril", "nisan", "nis"],
    &["may", "mai", "mei", "mayıs"],
    &["jun", "juni", "june", "juin", "haziran", "haz"],
    &["jul", "juli", "july", "juillet", "temmuz", "tem"],
    &["aug", "august", "agustus", "ağustos", "ağu", "aout"],
    &["sep", "september", "septembre", "eylül", "eyl"],
    &["oct", "oktober", "october", "octobre", "okt", "ekim", "eki"],
    &["nov", "november", "kasım", "kas", "novembre"],
    &["dec", "dez", "dezember", "december", "desember", "décembre", "aralık", "ara"],
];

/// A month name in lower case, the Turkish dotless and dotted I as i.
fn fold_month_name(token: &str) -> String {
    token.replace(['ı', 'İ'], "i").to_lowercase()
}

static MONTH_NUMBERS: LazyLock<HashMap<String, i64>> = LazyLock::new(|| {
    let mut numbers = HashMap::new();
    for (index, names) in MONTHS.iter().enumerate() {
        for name in *names {
            numbers.insert(fold_month_name(name), index as i64 + 1);
        }
    }
    numbers
});

/// A time alone, a lone four-digit number, money, codes, phone numbers, addresses: no date.
static DISCARD_PATTERNS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled(concat!(
        r"^[0-9]{2}:[0-9]{2}(?: |:|$)|",
        r"^[^0-9]*[0-9]{4}[^0-9]*$|",
        r"[$€¥Ұ£¢₽₱฿#₹]|",
        r"[A-Z]{3}[^A-Z]|",
        r"(?:^|[^0-9])(?:\+[0-9]{2}|[0-9]{3}|[0-9]{5})[^0-9]|",
        r"ftps?|https?|sftp|",
        r"\.(?:com|net|org|info|gov|edu|de|fr|io)\b|",
        r"IBAN|[A-Z]{2}[0-9]{2}|",
        r"®"
    ))
});

/// The numeric core every wording of [`TEXT_PATTERNS`] holds.
static DATE_CORE_PATTERN: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"[0-9]{1,4}[./][0-9]{1,2}[./][0-9]{2,4}"));
/// A date the page announces: English, German and Turkish wordings (three groups each).
static TEXT_PATTERNS: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(concat!(
        r#"(?:date[^0-9"]{0,20}|updated|last-modified|published|posted|on)[ :]{0,9}?([0-9]{1,4})[./]([0-9]{1,2})[./]([0-9]{2,4})|"#,
        r"(?:Datum|Stand|Veröffentlicht am):? ?([0-9]{1,2})\.([0-9]{1,2})\.([0-9]{2,4})|",
        r"(?:güncellen?me|yayı(?:m|n)lan?ma) {0,9}?(?:tarihi)? {0,9}?:? {0,9}?([0-9]{1,2})[./]([0-9]{1,2})[./]([0-9]{2,4})|",
        r"([0-9]{1,2})[./]([0-9]{1,2})[./]([0-9]{2,4}) {0,9}?(?:'de|'da|'te|'ta|’de|’da|’te|’ta|tarihinde) {0,9}(?:güncellendi|yayı(?:m|n)landı)"
    ))
});

/// The strftime directives that write a time of day or an offset.
const TIME_TZ_DIRECTIVES: [&str; 10] = ["%H", "%I", "%M", "%S", "%f", "%z", "%Z", "%p", "%X", "%c"];

/// A group's text, when the group took part.
pub(super) fn group<'a>(text: &'a str, groups: &[Option<(usize, usize)>], index: usize) -> Option<&'a str> {
    groups.get(index).copied().flatten().map(|(start, end)| &text[start..end])
}

fn number(text: &str) -> Option<i64> {
    text.parse().ok()
}

/// The words of `text` joined by single spaces.
pub(super) fn trim_text(text: &str) -> String {
    text.split(crate::utils::py_isspace).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The first `count` characters.
pub(super) fn head(text: &str, count: usize) -> &str {
    text.char_indices().nth(count).map_or(text, |(index, _)| &text[..index])
}

/// The date a URL holds as year, month and day.
pub(super) fn extract_url_date(url: Option<&str>, settings: &Settings) -> Option<String> {
    let url = url?;
    let groups = COMPLETE_URL.captures(url)?;
    let part = |index| group(url, &groups, index).and_then(number);
    validate_and_convert(Stamp::date(part(1)?, part(2)?, part(3)?), settings)
}

/// Day and month the other way round when the month cannot be one.
fn try_swap_values(day: i64, month: i64) -> (i64, i64) {
    if month > 12 && day <= 12 { (month, day) } else { (day, month) }
}

/// A date from day, month and year: two-digit years completed, day and month swapped when the
/// month cannot be one.
pub(super) fn build_dmy(day: i64, month: i64, year: i64) -> Option<Stamp> {
    let (day, month) = try_swap_values(day, month);
    Stamp::date(correct_year(year), month, day)
}

/// The first date written with a month name ("March 5, 2019", "5. März 2019", "5th of March
/// 2019"); a month name glued to the word before it counts.
pub(super) fn regex_parse(text: &str) -> Option<Stamp> {
    let mut position = 0;
    while position <= text.len() {
        let groups = LONG_TEXT_PATTERN.captures_from(text, position)?;
        let (start, end) = groups[0]?;
        let month_first = group(text, &groups, 1);
        let mut word = fold_month_name(month_first.or_else(|| group(text, &groups, 5)).unwrap_or(""));
        if month_first.is_some() {
            let chars: Vec<char> = word.chars().collect();
            let tail: Vec<char> = chars[chars.len().saturating_sub(12)..].to_vec();
            word = (0..tail.len().saturating_sub(2))
                .map(|index| tail[index..].iter().collect::<String>())
                .find(|suffix| MONTH_NUMBERS.contains_key(suffix))
                .unwrap_or_else(|| tail.iter().collect());
        }
        let Some(&month) = MONTH_NUMBERS.get(&word) else {
            // the matches can overlap
            position = start + text[start..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let day = group(text, &groups, 2).or_else(|| group(text, &groups, 4)).and_then(number);
        let year = group(text, &groups, 3).or_else(|| group(text, &groups, 6)).and_then(number);
        if let (Some(day), Some(year)) = (day, year)
            && let Some(date) = build_dmy(day, month, year)
        {
            return Some(date);
        }
        position = end;
    }
    None
}

fn parse_yyyymmdd(text: &str) -> Option<Stamp> {
    let chars: Vec<char> = text.chars().collect();
    let part = |start: usize, end: usize| -> Option<i64> {
        number(&chars[start.min(chars.len())..end.min(chars.len())].iter().collect::<String>())
    };
    Stamp::date(part(0, 4)?, part(4, 6)?, part(6, 8)?)
}

/// The dates a text may hold, the likeliest reading first.
fn date_candidates(text: &str) -> Vec<Option<Stamp>> {
    let mut candidates = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let all_digits = |start: usize, end: usize| {
        let part = &chars[start.min(chars.len())..end.min(chars.len())];
        !part.is_empty() && part.iter().all(char::is_ascii_digit)
    };
    // 1. a number first: year, month and day without separators, or an ISO 8601 date
    if all_digits(0, 4) {
        candidates.push(if all_digits(4, 8) { parse_yyyymmdd(text) } else { read_iso(text) });
    }
    // 2. eight digits on their own
    if let Some(groups) = YMD_NO_SEP_PATTERN.captures(text) {
        candidates.push(group(text, &groups, 1).and_then(parse_yyyymmdd));
    }
    // 3. year-month-day or day-month-year
    if let Some(groups) = YMD_PATTERN.captures(text) {
        let part = |index| group(text, &groups, index).and_then(number);
        candidates.push(if groups[3].is_some() {
            part(1).zip(part(2)).zip(part(3)).and_then(|((year, month), day)| Stamp::date(year, month, day))
        } else {
            part(4).zip(part(5)).zip(part(6)).and_then(|((day, month), year)| build_dmy(day, month, year))
        });
    }
    // 4. year and month
    if let Some(groups) = YM_PATTERN.captures(text) {
        let year = group(text, &groups, 1).or_else(|| group(text, &groups, 4)).and_then(number);
        let month = group(text, &groups, 2).or_else(|| group(text, &groups, 3)).and_then(number);
        candidates.push(year.zip(month).and_then(|(year, month)| Stamp::date(year, month, 1)));
    }
    // 5. a month name
    candidates.push(regex_parse(text));
    candidates
}

/// The first date the text holds within the bounds.
pub(super) fn custom_parse(text: &str, settings: &Settings) -> Option<Stamp> {
    date_candidates(text).into_iter().flatten().find(|date| in_range(date, &settings.min, &settings.max))
}

/// The date a short text expresses, within the bounds.
pub(super) fn try_date(text: Option<&str>, settings: &Settings) -> Option<Stamp> {
    let text = text.filter(|text| !text.is_empty())?;
    let trimmed = trim_text(text);
    let text = head(&trimmed, MAX_SEGMENT_LEN);
    // 4 to 18 digits
    let digits = text.chars().filter(|ch| crate::category::is_digit(*ch)).count();
    if text.is_empty() || !(4..=18).contains(&digits) {
        return None;
    }
    if DISCARD_PATTERNS.is_match(text) {
        return None;
    }
    if let Some(found) = custom_parse(text, settings) {
        return Some(found);
    }
    // dateparser, slower, for the plausible dates only
    if settings.extensive
        && TEXT_DATE_PATTERN.is_match(text)
        && DAY_TOKEN.is_match(text)
        && has_date_cue(text, settings)
    {
        let found = crate::dateparser::parse_relative_to(text, Some(latest_local_time()))?;
        let time = (found.hour(), found.minute(), found.second(), found.nanosecond() / 1000);
        return Stamp::at(i64::from(found.year()), i64::from(found.month()), i64::from(found.day()), time, None)
            .filter(|date| in_range(date, &settings.min, &settings.max));
    }
    None
}

/// The end of today's latest local time: local time runs up to 14 hours ahead of UTC (Line
/// Islands), so a publisher's same-day date in a zone ahead of the machine's clock is not in the
/// future, and a two-digit year or a date without a year is not set back.
fn latest_local_time() -> chrono::NaiveDateTime {
    let today = chrono::Utc::now().date_naive();
    today.and_hms_micro_opt(23, 59, 59, 999_999).expect("a valid time") + chrono::Duration::hours(14)
}

static TEXT_DATE_PATTERN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[.:,_/ -]"));
static DAY_TOKEN: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"(?<!\d)\d{1,2}(?!\d)"));
static YEAR_OR_MONTH: LazyLock<Pattern> = LazyLock::new(|| {
    let names: Vec<String> = MONTHS.iter().flat_map(|names| names.iter()).map(|name| regex::escape(name)).collect();
    Pattern::compiled_i(&format!(r"(?<!\d)\d{{4}}(?!\d)|\b(?:{})\b", names.join("|")))
});
static WORD: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"[^\W\d_]{3,}"));

/// Whether the text speaks of a date: its first year or known month decides (a year within the
/// bounds), else a month name of any language dateparser knows.
fn has_date_cue(text: &str, settings: &Settings) -> bool {
    if let Some((start, end)) = YEAR_OR_MONTH.find(text) {
        let found = &text[start..end];
        if !found.chars().all(crate::category::is_digit) {
            return true;
        }
        let year: i64 = found
            .chars()
            .filter_map(|ch| ch.to_digit(10).or_else(|| crate::category::decimal_value(ch)))
            .fold(0, |year, digit| year * 10 + i64::from(digit));
        return i64::from(settings.min.year()) <= year && year <= i64::from(settings.max.year());
    }
    let words = crate::dateparser::month_words();
    WORD.find_all(text)
        .into_iter()
        .any(|(start, end)| words.contains(&crate::dateparser::fold_month_name(&text[start..end])))
}

/// [`try_date`] written in the format.
pub(super) fn try_date_expr(text: Option<&str>, settings: &Settings) -> Option<String> {
    try_date(text, settings).map(|date| date.format(&settings.format))
}

/// The date in the URL of the page's Open Graph image.
pub(super) fn img_search(dom: &Dom, tree: Node, settings: &Settings) -> Option<String> {
    let element = dom.descendants(tree).into_iter().find(|element| {
        dom.is(*element, "meta") && dom.get(*element, "property") == Some("og:image") && dom.has(*element, "content")
    })?;
    extract_url_date(dom.get(element, "content"), settings)
}

/// The date the pattern finds first (its first group, `YYYY-M-D`), with the time of day and
/// offset of its second group when the format writes them.
pub(super) fn pattern_search(text: &str, pattern: &Pattern, settings: &Settings) -> Option<String> {
    let groups = pattern.captures(text)?;
    let date = group(text, &groups, 1)?;
    if !is_valid_ymd(date, &settings.min, &settings.max) {
        return None;
    }
    let time = group(text, &groups, 2).filter(|time| !time.is_empty());
    let full = time
        .filter(|_| TIME_TZ_DIRECTIVES.iter().any(|directive| settings.format.contains(directive)))
        .and_then(|time| custom_parse(&format!("{date}{time}"), settings))
        .map(|found| found.format(&settings.format));
    full.or_else(|| convert_ymd(date, &settings.format))
}

/// The date in the page's JSON-LD: the publication date for the original date, else the last
/// modification.
pub(super) fn json_search(dom: &Dom, tree: Node, settings: &Settings) -> Option<String> {
    let pattern: &Pattern = if settings.original { &JSON_PUBLISHED } else { &JSON_MODIFIED };
    dom.descendants(tree)
        .into_iter()
        .filter(|element| {
            dom.is(*element, "script")
                && matches!(dom.get(*element, "type"), Some("application/ld+json" | "application/settings+json"))
        })
        .filter_map(|element| dom.text(element).filter(|text| text.contains("\"date")))
        .find_map(|text| pattern_search(text, pattern, settings))
}

/// The byte offset `count` characters before `index` (or the start).
fn chars_before(text: &str, index: usize, count: usize) -> usize {
    text[..index].char_indices().rev().nth(count.saturating_sub(1)).map_or(0, |(found, _)| found)
}

/// The byte offset `count` characters after `index` (or the end).
fn chars_after(text: &str, index: usize, count: usize) -> usize {
    text[index..].char_indices().nth(count).map_or(text.len(), |(found, _)| index + found)
}

/// A date the page announces in words ("Published on 01.02.2019", "Stand: 1.2.19").
pub(super) fn idiosyncrasies_search(text: &str, settings: &Settings) -> Option<String> {
    // windows of 60 characters around the numeric cores, then the search from there on
    let cores = DATE_CORE_PATTERN.find_all(text);
    let mut found = None;
    let mut hit = false;
    for &(start, end) in cores.iter().take(1000) {
        let from = chars_before(text, start, 60);
        let until = chars_after(text, end, 60);
        if TEXT_PATTERNS.captures_from(&text[..until], from).is_some() {
            found = TEXT_PATTERNS.captures_from(text, from);
            hit = true;
            break;
        }
    }
    if !hit && cores.len() > 1000 {
        found = TEXT_PATTERNS.captures(text);
    }
    let groups = found?;
    let parts: Vec<i64> = groups[1..]
        .iter()
        .filter_map(|range| range.map(|(start, end)| &text[start..end]))
        .filter(|part| !part.is_empty())
        .map(|part| number(part).unwrap_or(-1))
        .collect();
    let first_len = groups[1..].iter().flatten().map(|(start, end)| end - start).find(|len| *len > 0)?;
    if parts.len() < 3 {
        return None;
    }
    let candidate = if first_len == 4 {
        Stamp::date(parts[0], parts[1], parts[2])
    } else {
        build_dmy(parts[0], parts[1], parts[2])
    };
    validate_and_convert(candidate, settings)
}
