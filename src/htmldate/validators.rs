//! Whether a date is plausible, and dates written out.

use std::sync::LazyLock;

use super::Settings;
use super::stamp::Stamp;
use crate::pattern::Pattern;

/// A `YYYY-MM-DD` date with its parts unpadded.
static UNPADDED_YMD: LazyLock<Pattern> =
    LazyLock::new(|| Pattern::compiled(r"^([0-9]{4})-(1[0-2]|0[1-9]|[1-9])-(3[0-1]|[1-2][0-9]|0[1-9]|[1-9]| [1-9])"));

/// Whether a date falls within the bounds.
pub(super) fn in_range(date: &Stamp, earliest: &Stamp, latest: &Stamp) -> bool {
    if !(earliest.year() <= date.year() && date.year() <= latest.year()) {
        return false;
    }
    let instant = date.timestamp();
    earliest.timestamp() <= instant && instant <= latest.timestamp()
}

fn number(text: &str) -> Option<i64> {
    text.parse().ok()
}

/// A `YYYY-MM-DD` text as a day: the parts at their fixed places (whatever separates them), else
/// unpadded parts separated by hyphens.
pub(super) fn read_ymd(text: &str) -> Option<Stamp> {
    let chars: Vec<char> = text.chars().collect();
    let part =
        |start: usize, end: usize| -> String { chars[start.min(chars.len())..end.min(chars.len())].iter().collect() };
    if let (Some(year), Some(month), Some(day)) = (number(&part(0, 4)), number(&part(5, 7)), number(&part(8, 10)))
        && let Some(date) = Stamp::date(year, month, day)
    {
        return Some(date);
    }
    read_unpadded_ymd(text)
}

/// A `YYYY-M-D` text (parts may be padded) that holds nothing else.
fn read_unpadded_ymd(text: &str) -> Option<Stamp> {
    let groups = UNPADDED_YMD.captures(text)?;
    let (_, end) = groups[0]?;
    if end != text.len() {
        return None;
    }
    let part = |index: usize| groups[index].and_then(|(start, end)| number(text[start..end].trim_start()));
    Stamp::date(part(1)?, part(2)?, part(3)?)
}

/// Whether a `YYYY-MM-DD` text names a day within the bounds.
pub(super) fn is_valid_ymd(text: &str, earliest: &Stamp, latest: &Stamp) -> bool {
    read_ymd(text).is_some_and(|date| in_range(&date, earliest, latest))
}

/// A `YYYY-M-D` text written in `format`.
pub(super) fn convert_ymd(text: &str, format: &str) -> Option<String> {
    read_unpadded_ymd(text).map(|date| date.format(format))
}

/// The date written in the format, when within the bounds.
pub(super) fn validate_and_convert(date: Option<Stamp>, settings: &Settings) -> Option<String> {
    date.filter(|date| in_range(date, &settings.min, &settings.max)).map(|date| date.format(&settings.format))
}

/// A two-digit year in the century it most likely belongs to (90 and up: 1900s).
pub(super) fn correct_year(year: i64) -> i64 {
    match year {
        90..=99 => year + 1900,
        ..90 => year + 2000,
        _ => year,
    }
}

/// The matches of `pattern`'s first group in `text` and how often each occurs (in the order first
/// seen), keeping those whose year (found by `year`'s first group) is within the bounds.
pub(super) fn plausible_year_filter(
    text: &str,
    pattern: &Pattern,
    year: &Pattern,
    settings: &Settings,
) -> Vec<(String, usize)> {
    let mut occurrences: Vec<(String, usize)> = Vec::new();
    for groups in pattern.captures_all(text) {
        let Some((start, end)) = groups.get(1).copied().flatten() else { continue };
        let item = &text[start..end];
        match occurrences.iter_mut().find(|(seen, _)| seen == item) {
            Some((_, count)) => *count += 1,
            None => occurrences.push((item.to_owned(), 1)),
        }
    }
    let (min_year, max_year) = (i64::from(settings.min.year()), i64::from(settings.max.year()));
    occurrences.retain(|(item, _)| {
        year.captures(item)
            .and_then(|groups| groups[1])
            .and_then(|(start, end)| number(&item[start..end]))
            .is_some_and(|found| (min_year..=max_year).contains(&correct_year(found)))
    });
    occurrences
}

/// The reference date moved by a new one: the oldest for the original date, else the newest
/// (compared as written, whatever their offsets).
pub(super) fn update_reference(reference: Option<Stamp>, candidate: Stamp, original: bool) -> Stamp {
    match reference {
        None => candidate,
        Some(reference) if original => {
            if candidate.wall < reference.wall {
                candidate
            } else {
                reference
            }
        }
        Some(reference) => {
            if candidate.wall > reference.wall {
                candidate
            } else {
                reference
            }
        }
    }
}

/// A year, month and day found in free text, written out when within the bounds and not older
/// than the copyright year (0: none).
pub(super) fn filter_ymd_candidate(parts: Option<[&str; 3]>, copyear: i64, settings: &Settings) -> Option<String> {
    let [year, month, day] = parts?;
    let pagedate = format!("{year}-{month}-{day}");
    if is_valid_ymd(&pagedate, &settings.min, &settings.max)
        && (copyear == 0 || number(year).is_some_and(|year| year >= copyear))
    {
        return convert_ymd(&pagedate, &settings.format);
    }
    None
}

/// The reference date written out, when within the bounds.
pub(super) fn check_extracted_reference(reference: Option<Stamp>, settings: &Settings) -> Option<String> {
    validate_and_convert(reference, settings)
}
